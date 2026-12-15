//! X11/XFixes clipboard backend and event-loop integration.

use std::collections::HashMap;
use std::error::Error;
use std::io;
use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mio::unix::SourceFd;
use mio::{Events, Interest, Poll, Registry, Token, Waker};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property,
    SelectionNotifyEvent, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use super::transfer::{
    CaptureEvent, CaptureOrderer, CaptureQueueError, CaptureSink, IncrReceiver,
    MAX_ACTIVE_TRANSFERS, MAX_TRANSFER_BYTES, OUTGOING_CHUNK_BYTES, TRANSFER_HARD_TIMEOUT,
    TRANSFER_IDLE_TIMEOUT, TextEncoding, TransferError, TransferProgress,
};

const X11_TOKEN: Token = Token(0);
const COMMAND_TOKEN: Token = Token(1);
const COMMAND_QUEUE_SIZE: usize = 64;
const SELECTION_NOTIFY_EVENT_TYPE: u8 = 31;

pub type BackendError = Box<dyn Error + Send + Sync>;

#[derive(Debug)]
pub enum ClipboardCommand {
    SetClipboardText(String),
    SetExcludedApplications(Vec<String>),
    Pause,
    PauseWithAck(SyncSender<()>),
    Resume,
    ResumeWithAck(SyncSender<()>),
    Shutdown,
}

#[derive(Clone)]
pub struct ClipboardControl {
    sender: SyncSender<ClipboardCommand>,
    waker: X11EventWaker,
}

impl ClipboardControl {
    pub fn new(sender: SyncSender<ClipboardCommand>, waker: X11EventWaker) -> Self {
        Self { sender, waker }
    }

    pub fn send(&self, command: ClipboardCommand) -> Result<(), BackendError> {
        if let ClipboardCommand::SetClipboardText(text) = &command
            && text.len() > MAX_TRANSFER_BYTES
        {
            return Err(TransferError::TooLarge {
                announced: text.len(),
                max: MAX_TRANSFER_BYTES,
            }
            .into());
        }
        if let ClipboardCommand::SetExcludedApplications(applications) = &command
            && (applications.len() > 64 || applications.iter().any(|name| name.len() > 255))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "application exclusion list exceeds its configured bounds",
            )
            .into());
        }
        match self.sender.try_send(command) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "clipboard command queue is full",
                )
                .into());
            }
            Err(TrySendError::Disconnected(_)) => {
                return Err(io::Error::other("clipboard X11 event loop has stopped").into());
            }
        }
        self.waker.wake()?;
        Ok(())
    }

    pub fn shutdown(&self) -> Result<(), BackendError> {
        self.sender
            .send(ClipboardCommand::Shutdown)
            .map_err(|_| io::Error::other("clipboard X11 event loop has stopped"))?;
        self.waker.wake()?;
        Ok(())
    }

    pub fn pause_and_wait(&self, timeout: Duration) -> Result<(), BackendError> {
        let (reply, acknowledged) = sync_channel(1);
        self.send(ClipboardCommand::PauseWithAck(reply))?;
        acknowledged.recv_timeout(timeout).map_err(|error| {
            io::Error::other(format!("clipboard pause was not acknowledged: {error}"))
        })?;
        Ok(())
    }

    pub fn resume_and_wait(&self, timeout: Duration) -> Result<(), BackendError> {
        let (reply, acknowledged) = sync_channel(1);
        self.send(ClipboardCommand::ResumeWithAck(reply))?;
        acknowledged.recv_timeout(timeout).map_err(|error| {
            io::Error::other(format!("clipboard resume was not acknowledged: {error}"))
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Atoms {
    selection: u32,
    utf8_string: u32,
    string: u32,
    text: u32,
    targets: u32,
    atom: u32,
    incr: u32,
    wm_class: u32,
    capture_property: u32,
}

struct InboundCapture {
    owner: u32,
    generation: u64,
    observed_at: i64,
    target: u32,
    encoding: TextEncoding,
    started_at: Instant,
    last_progress: Instant,
    receiver: Option<IncrReceiver>,
}

struct OutgoingTransfer {
    bytes: Vec<u8>,
    target_type: u32,
    offset: usize,
    started_at: Instant,
    last_progress: Instant,
}

impl InboundCapture {
    fn next_deadline(&self) -> Instant {
        let hard = self
            .started_at
            .checked_add(TRANSFER_HARD_TIMEOUT)
            .unwrap_or(self.started_at);
        let idle = self
            .last_progress
            .checked_add(TRANSFER_IDLE_TIMEOUT)
            .unwrap_or(self.last_progress);
        self.receiver
            .as_ref()
            .map(IncrReceiver::next_deadline)
            .map_or(hard.min(idle), |receiver| hard.min(idle).min(receiver))
    }
}

impl OutgoingTransfer {
    fn next_deadline(&self) -> Instant {
        let hard = self
            .started_at
            .checked_add(TRANSFER_HARD_TIMEOUT)
            .unwrap_or(self.started_at);
        let idle = self
            .last_progress
            .checked_add(TRANSFER_IDLE_TIMEOUT)
            .unwrap_or(self.last_progress);
        hard.min(idle)
    }
}

pub struct ClipboardBackend {
    connection: RustConnection,
    poll: Poll,
    commands: Receiver<ClipboardCommand>,
    root: u32,
    root_depth: u8,
    root_visual: u32,
    owner_window: u32,
    atoms: Atoms,
    incoming: HashMap<u32, InboundCapture>,
    outgoing: HashMap<(u32, u32), OutgoingTransfer>,
    orderer: CaptureOrderer,
    recording: bool,
    excluded_applications: Vec<String>,
    owned_text: Option<String>,
}

#[derive(Clone)]
pub struct X11EventWaker {
    waker: Arc<Waker>,
}

impl X11EventWaker {
    pub fn new(registry: &Registry, token: Token) -> io::Result<Self> {
        Ok(Self {
            waker: Arc::new(Waker::new(registry, token)?),
        })
    }

    pub fn wake(&self) -> io::Result<()> {
        self.waker.wake()
    }
}

impl ClipboardBackend {
    pub fn connect(display: Option<&str>) -> Result<(Self, ClipboardControl), BackendError> {
        Self::connect_with_configuration(display, "CLIPBOARD", true, Vec::new())
    }

    pub fn connect_with_selection(
        display: Option<&str>,
        selection_name: &str,
    ) -> Result<(Self, ClipboardControl), BackendError> {
        Self::connect_with_configuration(display, selection_name, true, Vec::new())
    }

    pub fn connect_with_configuration(
        display: Option<&str>,
        selection_name: &str,
        recording: bool,
        excluded_applications: Vec<String>,
    ) -> Result<(Self, ClipboardControl), BackendError> {
        if selection_name.is_empty() || selection_name == "PRIMARY" {
            return Err(
                io::Error::new(io::ErrorKind::InvalidInput, "invalid clipboard selection").into(),
            );
        }
        let (connection, screen_number) = x11rb::connect(display)?;
        let (root, root_depth, root_visual) = {
            let screen = &connection.setup().roots[screen_number];
            (screen.root, screen.root_depth, screen.root_visual)
        };
        let atoms = Atoms {
            selection: intern_atom(&connection, selection_name)?,
            utf8_string: intern_atom(&connection, "UTF8_STRING")?,
            string: intern_atom(&connection, "STRING")?,
            text: intern_atom(&connection, "TEXT")?,
            targets: intern_atom(&connection, "TARGETS")?,
            atom: intern_atom(&connection, "ATOM")?,
            incr: intern_atom(&connection, "INCR")?,
            wm_class: intern_atom(&connection, "WM_CLASS")?,
            capture_property: intern_atom(
                &connection,
                "_LINUX_CLIPBOARD_MANAGER_CAPTURE_PROPERTY",
            )?,
        };

        connection.xfixes_query_version(5, 0)?.reply()?;
        connection
            .xfixes_select_selection_input(
                root,
                atoms.selection,
                SelectionEventMask::SET_SELECTION_OWNER,
            )?
            .check()?;

        let owner_window = connection.generate_id()?;
        connection
            .create_window(
                root_depth,
                owner_window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                root_visual,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )?
            .check()?;
        connection.flush()?;

        let poll = Poll::new()?;
        let connection_fd = connection.stream().as_raw_fd();
        let mut source = SourceFd(&connection_fd);
        poll.registry()
            .register(&mut source, X11_TOKEN, Interest::READABLE)?;
        let waker = X11EventWaker::new(poll.registry(), COMMAND_TOKEN)?;
        let (sender, commands) = sync_channel(COMMAND_QUEUE_SIZE);

        let backend = Self {
            connection,
            poll,
            commands,
            root,
            root_depth,
            root_visual,
            owner_window,
            atoms,
            incoming: HashMap::new(),
            outgoing: HashMap::new(),
            orderer: CaptureOrderer::default(),
            recording,
            excluded_applications,
            owned_text: None,
        };
        Ok((backend, ClipboardControl::new(sender, waker)))
    }

    pub fn run<C: CaptureSink>(mut self, captures: C) -> Result<(), BackendError> {
        let mut events = Events::with_capacity(32);
        if self.handle_commands(&captures)? {
            self.release_selection()?;
            return Ok(());
        }
        if self.recording {
            self.capture_current_owner(&captures)?;
        }
        loop {
            self.drain_x11_events(&captures)?;
            self.expire_transfers(&captures)?;
            self.poll
                .poll(&mut events, self.next_timeout(Instant::now()))?;

            let mut shutdown = false;
            for event in events.iter() {
                if event.token() == COMMAND_TOKEN {
                    shutdown |= self.handle_commands(&captures)?;
                }
            }
            self.drain_x11_events(&captures)?;
            self.expire_transfers(&captures)?;
            if shutdown {
                self.release_selection()?;
                return Ok(());
            }
        }
    }

    fn handle_commands(&mut self, captures: &dyn CaptureSink) -> Result<bool, BackendError> {
        loop {
            match self.commands.try_recv() {
                Ok(ClipboardCommand::SetClipboardText(text)) => {
                    if text.is_empty() || text.len() > MAX_TRANSFER_BYTES {
                        continue;
                    }
                    self.cancel_all_inbound(captures)?;
                    self.outgoing.clear();
                    self.connection
                        .set_selection_owner(
                            self.owner_window,
                            self.atoms.selection,
                            x11rb::CURRENT_TIME,
                        )?
                        .check()?;
                    self.owned_text = Some(text);
                    self.connection.flush()?;
                }
                Ok(ClipboardCommand::SetExcludedApplications(exclusions)) => {
                    self.excluded_applications = exclusions;
                    self.cancel_all_inbound(captures)?;
                    self.capture_current_owner(captures)?;
                }
                Ok(ClipboardCommand::Pause) => {
                    self.recording = false;
                    self.cancel_all_inbound(captures)?;
                }
                Ok(ClipboardCommand::PauseWithAck(reply)) => {
                    self.recording = false;
                    self.cancel_all_inbound(captures)?;
                    let _ = reply.try_send(());
                }
                Ok(ClipboardCommand::Resume) => {
                    self.recording = true;
                    self.capture_current_owner(captures)?;
                }
                Ok(ClipboardCommand::ResumeWithAck(reply)) => {
                    self.recording = true;
                    self.capture_current_owner(captures)?;
                    let _ = reply.try_send(());
                }
                Ok(ClipboardCommand::Shutdown) => return Ok(true),
                Err(TryRecvError::Empty) => return Ok(false),
                Err(TryRecvError::Disconnected) => return Ok(true),
            }
        }
    }

    fn drain_x11_events(&mut self, captures: &dyn CaptureSink) -> Result<(), BackendError> {
        while let Some(event) = self.connection.poll_for_event()? {
            self.handle_event(event, captures)?;
        }
        Ok(())
    }

    fn handle_event(
        &mut self,
        event: Event,
        captures: &dyn CaptureSink,
    ) -> Result<(), BackendError> {
        match event {
            Event::XfixesSelectionNotify(event) if event.selection == self.atoms.selection => {
                self.handle_owner_change(event.owner, event.timestamp, captures)?;
            }
            Event::SelectionNotify(event) => self.handle_selection_notify(event, captures)?,
            Event::PropertyNotify(event) => self.handle_property_notify(event, captures)?,
            Event::SelectionRequest(event) => self.handle_selection_request(event)?,
            Event::SelectionClear(event)
                if event.selection == self.atoms.selection && event.owner == self.owner_window =>
            {
                self.owned_text = None;
                self.outgoing.clear();
            }
            _ => {}
        }
        Ok(())
    }

    fn capture_current_owner(&mut self, captures: &dyn CaptureSink) -> Result<(), BackendError> {
        let owner = self
            .connection
            .get_selection_owner(self.atoms.selection)?
            .reply()?
            .owner;
        self.handle_owner_change(owner, x11rb::CURRENT_TIME, captures)
    }

    fn handle_owner_change(
        &mut self,
        owner: u32,
        request_time: u32,
        captures: &dyn CaptureSink,
    ) -> Result<(), BackendError> {
        if owner == self.owner_window {
            return Ok(());
        }
        self.owned_text = None;
        self.outgoing.clear();
        let stale_windows: Vec<u32> = self
            .incoming
            .iter()
            .filter_map(|(window, capture)| (capture.owner != owner).then_some(*window))
            .collect();
        for requestor in stale_windows {
            self.cancel_capture(requestor, captures)?;
        }
        if owner == 0 || !self.recording {
            return Ok(());
        }
        if self.owner_is_excluded(owner)? {
            return Ok(());
        }

        let generation = match self.orderer.begin(owner, current_time_millis()) {
            Ok(generation) => generation,
            Err(error) => {
                eprintln!("clipboardd: cannot queue clipboard capture: {error}");
                return Ok(());
            }
        };
        let requestor = self.connection.generate_id()?;
        if let Err(error) = self
            .connection
            .create_window(
                self.root_depth,
                requestor,
                self.root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                self.root_visual,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )?
            .check()
        {
            let _ = self.orderer.cancel(generation);
            return Err(error.into());
        }

        let now = Instant::now();
        let request_time = if request_time == 0 {
            x11rb::CURRENT_TIME
        } else {
            request_time
        };
        self.incoming.insert(
            requestor,
            InboundCapture {
                owner,
                generation,
                observed_at: current_time_millis(),
                target: self.atoms.utf8_string,
                encoding: TextEncoding::Utf8,
                started_at: now,
                last_progress: now,
                receiver: None,
            },
        );
        self.connection
            .convert_selection(
                requestor,
                self.atoms.selection,
                self.atoms.utf8_string,
                self.atoms.capture_property,
                request_time,
            )?
            .check()?;
        self.connection.flush()?;
        Ok(())
    }

    fn handle_selection_notify(
        &mut self,
        event: x11rb::protocol::xproto::SelectionNotifyEvent,
        captures: &dyn CaptureSink,
    ) -> Result<(), BackendError> {
        if event.selection != self.atoms.selection || event.requestor == self.owner_window {
            return Ok(());
        }
        let Some(capture) = self.incoming.get(&event.requestor) else {
            return Ok(());
        };
        if event.target != capture.target {
            return Ok(());
        }
        if event.property == 0 {
            if capture.target == self.atoms.utf8_string {
                if let Some(capture) = self.incoming.get_mut(&event.requestor) {
                    capture.target = self.atoms.string;
                    capture.encoding = TextEncoding::Latin1;
                    capture.last_progress = Instant::now();
                }
                self.connection
                    .convert_selection(
                        event.requestor,
                        self.atoms.selection,
                        self.atoms.string,
                        self.atoms.capture_property,
                        event.time,
                    )?
                    .check()?;
                self.connection.flush()?;
                return Ok(());
            }
            self.cancel_capture(event.requestor, captures)?;
            return Ok(());
        }
        if event.property != self.atoms.capture_property {
            self.cancel_capture(event.requestor, captures)?;
            return Ok(());
        }

        let property = self
            .connection
            .get_property(
                true,
                event.requestor,
                self.atoms.capture_property,
                0u32,
                0,
                (MAX_TRANSFER_BYTES.div_ceil(4) + 1) as u32,
            )?
            .reply()?;
        let now = Instant::now();
        if property.bytes_after != 0 {
            self.cancel_capture(event.requestor, captures)?;
            return Ok(());
        }
        if property.type_ == self.atoms.incr {
            if property.format != 32 || property.value.len() != 4 {
                self.cancel_capture(event.requestor, captures)?;
                return Ok(());
            }
            let expected_bytes = u32::from_ne_bytes(property.value[..4].try_into()?);
            let capture = self
                .incoming
                .get(&event.requestor)
                .ok_or_else(|| io::Error::other("clipboard INCR request disappeared"))?;
            let receiver = match IncrReceiver::new_with_encoding(
                capture.owner,
                capture.generation,
                capture.observed_at,
                capture.target,
                expected_bytes,
                capture.encoding,
                now,
            ) {
                Ok(receiver) => receiver,
                Err(error) => {
                    eprintln!("clipboardd: rejected clipboard INCR header: {error}");
                    self.cancel_capture(event.requestor, captures)?;
                    return Ok(());
                }
            };
            if let Some(capture) = self.incoming.get_mut(&event.requestor) {
                capture.last_progress = now;
                capture.receiver = Some(receiver);
            }
            return Ok(());
        }
        if property.format != 8 || property.value.len() > MAX_TRANSFER_BYTES {
            self.cancel_capture(event.requestor, captures)?;
            return Ok(());
        }
        let text = match decode_text(property.type_, event.target, self.atoms, &property.value) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("clipboardd: rejected unsupported clipboard text: {error}");
                self.cancel_capture(event.requestor, captures)?;
                return Ok(());
            }
        };
        self.complete_capture(event.requestor, text, captures)
    }

    fn handle_property_notify(
        &mut self,
        event: x11rb::protocol::xproto::PropertyNotifyEvent,
        captures: &dyn CaptureSink,
    ) -> Result<(), BackendError> {
        if self
            .incoming
            .get(&event.window)
            .is_some_and(|capture| capture.receiver.is_some())
            && event.atom == self.atoms.capture_property
            && event.state == Property::NEW_VALUE
        {
            self.receive_incr_chunk(event.window, captures)?;
            return Ok(());
        }
        if event.state == Property::DELETE {
            self.send_outgoing_chunk(event.window, event.atom)?;
        }
        Ok(())
    }

    fn receive_incr_chunk(
        &mut self,
        requestor: u32,
        captures: &dyn CaptureSink,
    ) -> Result<(), BackendError> {
        let property = self
            .connection
            .get_property(
                true,
                requestor,
                self.atoms.capture_property,
                0u32,
                0,
                (MAX_TRANSFER_BYTES.div_ceil(4) + 1) as u32,
            )?
            .reply()?;
        if property.bytes_after != 0 {
            self.cancel_capture(requestor, captures)?;
            return Ok(());
        }
        let now = Instant::now();
        let result = {
            let Some(capture) = self.incoming.get_mut(&requestor) else {
                return Ok(());
            };
            let Some(receiver) = capture.receiver.as_mut() else {
                return Ok(());
            };
            capture.last_progress = now;
            receiver.push_chunk(property.type_, property.format, &property.value, now)
        };
        match result {
            Ok(TransferProgress::Continue) => Ok(()),
            Ok(TransferProgress::Complete(event)) => {
                self.complete_capture(requestor, event.text, captures)
            }
            Err(error) => {
                eprintln!("clipboardd: aborted malformed clipboard transfer: {error}");
                self.cancel_capture(requestor, captures)
            }
        }
    }

    fn complete_capture(
        &mut self,
        requestor: u32,
        text: String,
        captures: &dyn CaptureSink,
    ) -> Result<(), BackendError> {
        let Some(capture) = self.incoming.remove(&requestor) else {
            return Ok(());
        };
        self.connection.destroy_window(requestor)?.check()?;
        self.connection.flush()?;
        let current_owner = self
            .connection
            .get_selection_owner(self.atoms.selection)?
            .reply()?
            .owner;
        let ready = if current_owner == capture.owner {
            self.orderer.complete(capture.generation, text)?
        } else {
            self.orderer.cancel(capture.generation)?
        };
        self.deliver_captures(ready, captures)
    }

    fn cancel_capture(
        &mut self,
        requestor: u32,
        captures: &dyn CaptureSink,
    ) -> Result<(), BackendError> {
        let Some(capture) = self.incoming.remove(&requestor) else {
            return Ok(());
        };
        self.connection.destroy_window(requestor)?.check()?;
        self.connection.flush()?;
        let ready = self.orderer.cancel(capture.generation).unwrap_or_default();
        self.deliver_captures(ready, captures)
    }

    fn owner_is_excluded(&self, owner: u32) -> Result<bool, BackendError> {
        if self.excluded_applications.is_empty() {
            return Ok(false);
        }
        let property = match self.connection.get_property(
            false,
            owner,
            self.atoms.wm_class,
            self.atoms.string,
            0,
            1024,
        ) {
            Ok(cookie) => match cookie.reply() {
                Ok(reply) => reply,
                Err(_) => return Ok(false),
            },
            Err(error) => return Err(error.into()),
        };
        if property.type_ != self.atoms.string
            || property.format != 8
            || property.bytes_after != 0
            || property.value.len() > 4096
        {
            return Ok(false);
        }
        Ok(wm_class_is_excluded(
            &property.value,
            &self.excluded_applications,
        ))
    }

    fn cancel_all_inbound(&mut self, captures: &dyn CaptureSink) -> Result<(), BackendError> {
        let requestors: Vec<u32> = self.incoming.keys().copied().collect();
        for requestor in requestors {
            self.cancel_capture(requestor, captures)?;
        }
        Ok(())
    }

    fn deliver_captures(
        &self,
        events: Vec<CaptureEvent>,
        captures: &dyn CaptureSink,
    ) -> Result<(), BackendError> {
        for event in events {
            if event.text.is_empty() {
                continue;
            }
            match captures.try_send_capture(event) {
                Ok(()) => {}
                Err(CaptureQueueError::Full) => {
                    eprintln!(
                        "clipboardd: capture queue is full; completed clipboard item dropped"
                    );
                }
                Err(CaptureQueueError::Disconnected) => {
                    return Err(io::Error::other("history worker has stopped").into());
                }
            }
        }
        Ok(())
    }

    fn handle_selection_request(
        &mut self,
        request: x11rb::protocol::xproto::SelectionRequestEvent,
    ) -> Result<(), BackendError> {
        if request.owner != self.owner_window || request.selection != self.atoms.selection {
            return self.notify_selection_request(request, 0);
        }
        let Some(text) = self.owned_text.as_deref() else {
            return self.notify_selection_request(request, 0);
        };
        let Some((target_type, format, bytes)) = self.selection_data(request.target, text) else {
            return self.notify_selection_request(request, 0);
        };
        let property = if request.property == 0 {
            request.target
        } else {
            request.property
        };
        if bytes.len() <= OUTGOING_CHUNK_BYTES {
            let result = self
                .connection
                .change_property(
                    PropMode::REPLACE,
                    request.requestor,
                    property,
                    target_type,
                    format,
                    if format == 32 {
                        (bytes.len() / 4) as u32
                    } else {
                        bytes.len() as u32
                    },
                    &bytes,
                )?
                .check();
            if let Err(error) = result {
                eprintln!("clipboardd: clipboard requestor disappeared: {error}");
                return Ok(());
            }
            return self.notify_selection_request(request, property);
        }
        if self.outgoing.len() >= MAX_ACTIVE_TRANSFERS {
            return self.notify_selection_request(request, 0);
        }

        let selected = self
            .connection
            .change_window_attributes(
                request.requestor,
                &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )?
            .check();
        if let Err(error) = selected {
            eprintln!("clipboardd: cannot serve clipboard request: {error}");
            return Ok(());
        }
        let announced_length = (bytes.len() as u32).to_ne_bytes();
        if let Err(error) = self
            .connection
            .change_property(
                PropMode::REPLACE,
                request.requestor,
                property,
                self.atoms.incr,
                32,
                1,
                &announced_length,
            )?
            .check()
        {
            eprintln!("clipboardd: cannot start clipboard INCR transfer: {error}");
            return Ok(());
        }
        self.outgoing.insert(
            (request.requestor, property),
            OutgoingTransfer {
                bytes,
                target_type,
                offset: 0,
                started_at: Instant::now(),
                last_progress: Instant::now(),
            },
        );
        self.connection.flush()?;
        if let Err(error) = self.send_selection_notify(request, property) {
            self.outgoing.remove(&(request.requestor, property));
            eprintln!("clipboardd: clipboard requestor disappeared: {error}");
        }
        Ok(())
    }

    fn selection_data(&self, target: u32, text: &str) -> Option<(u32, u8, Vec<u8>)> {
        if target == self.atoms.targets {
            let mut targets = vec![self.atoms.targets, self.atoms.utf8_string, self.atoms.text];
            if text
                .chars()
                .all(|character| character as u32 <= u8::MAX as u32)
            {
                targets.push(self.atoms.string);
            }
            let bytes: Vec<u8> = targets.into_iter().flat_map(u32::to_ne_bytes).collect();
            return Some((self.atoms.atom, 32, bytes));
        }
        if target == self.atoms.utf8_string || target == self.atoms.text {
            return Some((self.atoms.utf8_string, 8, text.as_bytes().to_vec()));
        }
        if target == self.atoms.string {
            let mut bytes = Vec::with_capacity(text.chars().count());
            for character in text.chars() {
                let value = character as u32;
                if value > u8::MAX as u32 {
                    return None;
                }
                bytes.push(value as u8);
            }
            return Some((self.atoms.string, 8, bytes));
        }
        None
    }

    fn send_selection_notify(
        &self,
        request: x11rb::protocol::xproto::SelectionRequestEvent,
        property: u32,
    ) -> Result<(), BackendError> {
        let notification = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT_TYPE,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property,
        };
        self.connection
            .send_event(false, request.requestor, EventMask::NO_EVENT, notification)?
            .check()?;
        self.connection.flush()?;
        Ok(())
    }

    fn notify_selection_request(
        &self,
        request: x11rb::protocol::xproto::SelectionRequestEvent,
        property: u32,
    ) -> Result<(), BackendError> {
        if let Err(error) = self.send_selection_notify(request, property) {
            eprintln!("clipboardd: clipboard requestor disappeared: {error}");
        }
        Ok(())
    }

    fn send_outgoing_chunk(&mut self, requestor: u32, property: u32) -> Result<(), BackendError> {
        let key = (requestor, property);
        let Some(mut transfer) = self.outgoing.remove(&key) else {
            return Ok(());
        };
        if Instant::now() >= transfer.next_deadline() {
            return Ok(());
        }
        if transfer.offset >= transfer.bytes.len() {
            if let Err(error) = self
                .connection
                .change_property(
                    PropMode::REPLACE,
                    requestor,
                    property,
                    transfer.target_type,
                    8,
                    0,
                    &[],
                )?
                .check()
            {
                eprintln!("clipboardd: clipboard requestor disappeared: {error}");
            }
            self.connection.flush()?;
            return Ok(());
        }

        let end = (transfer.offset + OUTGOING_CHUNK_BYTES).min(transfer.bytes.len());
        let chunk = &transfer.bytes[transfer.offset..end];
        if let Err(error) = self
            .connection
            .change_property(
                PropMode::REPLACE,
                requestor,
                property,
                transfer.target_type,
                8,
                chunk.len() as u32,
                chunk,
            )?
            .check()
        {
            eprintln!("clipboardd: clipboard requestor disappeared: {error}");
            return Ok(());
        }
        transfer.offset = end;
        transfer.last_progress = Instant::now();
        self.outgoing.insert(key, transfer);
        self.connection.flush()?;
        Ok(())
    }

    fn release_selection(&mut self) -> Result<(), BackendError> {
        let owner = self
            .connection
            .get_selection_owner(self.atoms.selection)?
            .reply()?
            .owner;
        if owner == self.owner_window {
            self.connection
                .set_selection_owner(0u32, self.atoms.selection, x11rb::CURRENT_TIME)?
                .check()?;
        }
        self.owned_text = None;
        self.outgoing.clear();
        self.connection.flush()?;
        Ok(())
    }

    fn next_timeout(&self, now: Instant) -> Option<Duration> {
        self.incoming
            .values()
            .map(InboundCapture::next_deadline)
            .chain(self.outgoing.values().map(OutgoingTransfer::next_deadline))
            .min()
            .map(|deadline| deadline.saturating_duration_since(now))
    }

    fn expire_transfers(&mut self, captures: &dyn CaptureSink) -> Result<(), BackendError> {
        let now = Instant::now();
        let expired_inbound: Vec<u32> = self
            .incoming
            .iter()
            .filter_map(|(window, capture)| (now >= capture.next_deadline()).then_some(*window))
            .collect();
        for requestor in expired_inbound {
            self.cancel_capture(requestor, captures)?;
        }
        self.outgoing
            .retain(|_, transfer| now < transfer.next_deadline());
        Ok(())
    }
}

fn intern_atom(connection: &RustConnection, name: &str) -> Result<u32, BackendError> {
    Ok(connection
        .intern_atom(false, name.as_bytes())?
        .reply()?
        .atom)
}

fn decode_text(
    actual_type: u32,
    expected_type: u32,
    atoms: Atoms,
    bytes: &[u8],
) -> Result<String, TransferError> {
    let text = if actual_type == atoms.utf8_string {
        String::from_utf8(bytes.to_vec()).map_err(|_| TransferError::InvalidUtf8)?
    } else if actual_type == atoms.string {
        bytes.iter().copied().map(char::from).collect()
    } else {
        return Err(TransferError::WrongType {
            expected: expected_type,
            actual: actual_type,
        });
    };
    if text.len() > MAX_TRANSFER_BYTES {
        return Err(TransferError::TooLarge {
            announced: text.len(),
            max: MAX_TRANSFER_BYTES,
        });
    }
    Ok(text)
}

fn wm_class_is_excluded(wm_class: &[u8], excluded_applications: &[String]) -> bool {
    wm_class
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| part.iter().copied().map(char::from).collect::<String>())
        .any(|class| {
            excluded_applications
                .iter()
                .any(|excluded| class.eq_ignore_ascii_case(excluded))
        })
}

fn current_time_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::wm_class_is_excluded;

    #[test]
    fn wm_class_exclusion_matches_instance_or_class_case_insensitively() {
        let excluded = vec!["exampleeditor".to_owned()];

        assert!(wm_class_is_excluded(
            b"synthetic-instance\0ExampleEditor\0",
            &excluded
        ));
    }

    #[test]
    fn wm_class_exclusion_requires_an_exact_name() {
        let excluded = vec!["editor".to_owned()];

        assert!(!wm_class_is_excluded(
            b"editor-plus\0ExampleEditor\0",
            &excluded
        ));
    }
}
