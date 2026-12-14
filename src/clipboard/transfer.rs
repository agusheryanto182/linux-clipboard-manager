//! Bounded X11 INCR transfer and capture ordering state.

use std::collections::BTreeMap;
use std::sync::mpsc::{SyncSender, TrySendError};
use std::time::{Duration, Instant};

pub const MAX_TRANSFER_BYTES: usize = 256 * 1024;
pub const MAX_ACTIVE_TRANSFERS: usize = 8;
pub const OUTGOING_CHUNK_BYTES: usize = 16 * 1024;
pub const TRANSFER_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
pub const TRANSFER_HARD_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaptureEvent {
    pub owner: u32,
    pub observed_at: i64,
    pub generation: u64,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureQueueError {
    Full,
    Disconnected,
}

pub trait CaptureSink: Send + Sync {
    fn try_send_capture(&self, event: CaptureEvent) -> Result<(), CaptureQueueError>;
}

impl CaptureSink for SyncSender<CaptureEvent> {
    fn try_send_capture(&self, event: CaptureEvent) -> Result<(), CaptureQueueError> {
        self.try_send(event).map_err(|error| match error {
            TrySendError::Full(_) => CaptureQueueError::Full,
            TrySendError::Disconnected(_) => CaptureQueueError::Disconnected,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransferError {
    TooLarge { announced: usize, max: usize },
    TooManyTransfers { max: usize },
    InvalidFormat(u8),
    WrongType { expected: u32, actual: u32 },
    LengthMismatch { expected: usize, received: usize },
    Incomplete { expected: usize, received: usize },
    IdleTimeout,
    HardTimeout,
    InvalidUtf8,
    UnknownGeneration(u64),
    GenerationAlreadyResolved(u64),
    GenerationOverflow,
}

impl std::fmt::Display for TransferError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge { announced, max } => {
                write!(
                    formatter,
                    "clipboard transfer size {announced} exceeds maximum {max}"
                )
            }
            Self::TooManyTransfers { max } => {
                write!(formatter, "clipboard transfer limit {max} is reached")
            }
            Self::InvalidFormat(format) => {
                write!(
                    formatter,
                    "clipboard transfer format {format} is unsupported"
                )
            }
            Self::WrongType { expected, actual } => {
                write!(
                    formatter,
                    "clipboard transfer type {actual} does not match {expected}"
                )
            }
            Self::LengthMismatch { expected, received } => write!(
                formatter,
                "clipboard transfer length {received} exceeds announced length {expected}"
            ),
            Self::Incomplete { expected, received } => write!(
                formatter,
                "clipboard transfer ended after {received} of {expected} bytes"
            ),
            Self::IdleTimeout => formatter.write_str("clipboard transfer timed out while idle"),
            Self::HardTimeout => formatter.write_str("clipboard transfer exceeded its deadline"),
            Self::InvalidUtf8 => formatter.write_str("clipboard transfer is not valid UTF-8"),
            Self::UnknownGeneration(generation) => {
                write!(
                    formatter,
                    "clipboard transfer generation {generation} is unknown"
                )
            }
            Self::GenerationAlreadyResolved(generation) => write!(
                formatter,
                "clipboard transfer generation {generation} is already resolved"
            ),
            Self::GenerationOverflow => {
                formatter.write_str("clipboard generation counter overflowed")
            }
        }
    }
}

impl std::error::Error for TransferError {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TransferProgress {
    Continue,
    Complete(CaptureEvent),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextEncoding {
    Utf8,
    Latin1,
}

pub struct IncrReceiver {
    owner: u32,
    generation: u64,
    observed_at: i64,
    expected_type: u32,
    expected_bytes: usize,
    encoding: TextEncoding,
    received: Vec<u8>,
    started_at: Instant,
    last_progress: Instant,
}

impl IncrReceiver {
    pub fn new(
        owner: u32,
        generation: u64,
        observed_at: i64,
        expected_type: u32,
        expected_bytes: u32,
        started_at: Instant,
    ) -> Result<Self, TransferError> {
        Self::new_with_encoding(
            owner,
            generation,
            observed_at,
            expected_type,
            expected_bytes,
            TextEncoding::Utf8,
            started_at,
        )
    }

    pub fn new_with_encoding(
        owner: u32,
        generation: u64,
        observed_at: i64,
        expected_type: u32,
        expected_bytes: u32,
        encoding: TextEncoding,
        started_at: Instant,
    ) -> Result<Self, TransferError> {
        let expected_bytes = expected_bytes as usize;
        if expected_bytes > MAX_TRANSFER_BYTES {
            return Err(TransferError::TooLarge {
                announced: expected_bytes,
                max: MAX_TRANSFER_BYTES,
            });
        }
        Ok(Self {
            owner,
            generation,
            observed_at,
            expected_type,
            expected_bytes,
            encoding,
            received: Vec::with_capacity(expected_bytes),
            started_at,
            last_progress: started_at,
        })
    }

    pub fn check_timeout(&self, now: Instant) -> Result<(), TransferError> {
        if now.saturating_duration_since(self.started_at) >= TRANSFER_HARD_TIMEOUT {
            return Err(TransferError::HardTimeout);
        }
        if now.saturating_duration_since(self.last_progress) >= TRANSFER_IDLE_TIMEOUT {
            return Err(TransferError::IdleTimeout);
        }
        Ok(())
    }

    pub fn next_deadline(&self) -> Instant {
        let hard_deadline = self
            .started_at
            .checked_add(TRANSFER_HARD_TIMEOUT)
            .unwrap_or(self.started_at);
        let idle_deadline = self
            .last_progress
            .checked_add(TRANSFER_IDLE_TIMEOUT)
            .unwrap_or(self.last_progress);
        hard_deadline.min(idle_deadline)
    }

    pub fn push_chunk(
        &mut self,
        actual_type: u32,
        format: u8,
        bytes: &[u8],
        now: Instant,
    ) -> Result<TransferProgress, TransferError> {
        self.check_timeout(now)?;
        if format != 8 {
            return Err(TransferError::InvalidFormat(format));
        }
        if actual_type != self.expected_type {
            return Err(TransferError::WrongType {
                expected: self.expected_type,
                actual: actual_type,
            });
        }
        if bytes.is_empty() {
            if self.received.len() != self.expected_bytes {
                return Err(TransferError::Incomplete {
                    expected: self.expected_bytes,
                    received: self.received.len(),
                });
            }
            let bytes = std::mem::take(&mut self.received);
            let text = match self.encoding {
                TextEncoding::Utf8 => {
                    String::from_utf8(bytes).map_err(|_| TransferError::InvalidUtf8)?
                }
                TextEncoding::Latin1 => bytes.into_iter().map(char::from).collect(),
            };
            if text.len() > MAX_TRANSFER_BYTES {
                return Err(TransferError::TooLarge {
                    announced: text.len(),
                    max: MAX_TRANSFER_BYTES,
                });
            }
            return Ok(TransferProgress::Complete(CaptureEvent {
                owner: self.owner,
                observed_at: self.observed_at,
                generation: self.generation,
                text,
            }));
        }

        let received = self.received.len().saturating_add(bytes.len());
        if received > MAX_TRANSFER_BYTES {
            return Err(TransferError::TooLarge {
                announced: received,
                max: MAX_TRANSFER_BYTES,
            });
        }
        if received > self.expected_bytes {
            return Err(TransferError::LengthMismatch {
                expected: self.expected_bytes,
                received,
            });
        }
        self.received.extend_from_slice(bytes);
        self.last_progress = now;
        Ok(TransferProgress::Continue)
    }
}

#[derive(Default)]
pub struct CaptureOrderer {
    next_generation: u64,
    next_to_emit: u64,
    pending: BTreeMap<u64, PendingCapture>,
}

enum PendingCapture {
    Active { owner: u32, observed_at: i64 },
    Completed(CaptureEvent),
    Cancelled,
}

impl CaptureOrderer {
    pub fn begin(&mut self, owner: u32, observed_at: i64) -> Result<u64, TransferError> {
        if self.pending.len() >= MAX_ACTIVE_TRANSFERS {
            return Err(TransferError::TooManyTransfers {
                max: MAX_ACTIVE_TRANSFERS,
            });
        }
        let generation = self
            .next_generation
            .checked_add(1)
            .ok_or(TransferError::GenerationOverflow)?;
        self.next_generation = generation;
        if self.next_to_emit == 0 {
            self.next_to_emit = generation;
        }
        self.pending
            .insert(generation, PendingCapture::Active { owner, observed_at });
        Ok(generation)
    }

    pub fn complete(
        &mut self,
        generation: u64,
        text: String,
    ) -> Result<Vec<CaptureEvent>, TransferError> {
        let event = match self.pending.get(&generation) {
            Some(PendingCapture::Active { owner, observed_at }) => CaptureEvent {
                owner: *owner,
                observed_at: *observed_at,
                generation,
                text,
            },
            Some(_) => return Err(TransferError::GenerationAlreadyResolved(generation)),
            None => return Err(TransferError::UnknownGeneration(generation)),
        };
        self.pending
            .insert(generation, PendingCapture::Completed(event));
        Ok(self.drain_ready())
    }

    pub fn cancel(&mut self, generation: u64) -> Result<Vec<CaptureEvent>, TransferError> {
        match self.pending.get(&generation) {
            Some(PendingCapture::Active { .. }) => {
                self.pending.insert(generation, PendingCapture::Cancelled);
            }
            Some(_) => return Err(TransferError::GenerationAlreadyResolved(generation)),
            None => return Err(TransferError::UnknownGeneration(generation)),
        }
        Ok(self.drain_ready())
    }

    pub fn cancel_owner(&mut self, owner: u32) -> Vec<CaptureEvent> {
        for pending in self.pending.values_mut() {
            if matches!(pending, PendingCapture::Active { owner: active_owner, .. } if *active_owner == owner)
            {
                *pending = PendingCapture::Cancelled;
            }
        }
        self.drain_ready()
    }

    fn drain_ready(&mut self) -> Vec<CaptureEvent> {
        let mut events = Vec::new();
        loop {
            match self.pending.get(&self.next_to_emit) {
                Some(PendingCapture::Completed(_)) => {
                    if let Some(PendingCapture::Completed(event)) =
                        self.pending.remove(&self.next_to_emit)
                    {
                        events.push(event);
                        self.next_to_emit = self.next_to_emit.saturating_add(1);
                    }
                }
                Some(PendingCapture::Cancelled) => {
                    self.pending.remove(&self.next_to_emit);
                    self.next_to_emit = self.next_to_emit.saturating_add(1);
                }
                Some(PendingCapture::Active { .. }) | None => break,
            }
        }
        events
    }
}
