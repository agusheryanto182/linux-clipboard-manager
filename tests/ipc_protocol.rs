use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};

use linux_clipboard_manager::ipc::protocol::{
    CaptureState, DaemonStatus, FrameError, MAX_FRAME_SIZE, PROTOCOL_VERSION, ProtocolError,
    Request, RequestEnvelope, Response, ResponseEnvelope, read_frame, validate_protocol_version,
    write_frame,
};
use serde::ser::SerializeSeq;

struct CountedSequence<'a> {
    serialized_items: &'a AtomicUsize,
    length: usize,
}

impl serde::Serialize for CountedSequence<'_> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut sequence = serializer.serialize_seq(Some(self.length))?;
        for _ in 0..self.length {
            self.serialized_items.fetch_add(1, Ordering::Relaxed);
            sequence.serialize_element(&0u8)?;
        }
        sequence.end()
    }
}

#[test]
fn frame_round_trips_ping() {
    let request = RequestEnvelope {
        protocol_version: PROTOCOL_VERSION,
        request: Request::Ping,
    };
    let mut bytes = Vec::new();
    write_frame(&mut bytes, &request).unwrap();

    let decoded: RequestEnvelope = read_frame(&mut Cursor::new(bytes)).unwrap();
    assert_eq!(decoded, request);
}

#[test]
fn rejects_zero_length_frame() {
    let result = read_frame::<_, RequestEnvelope>(&mut Cursor::new([0, 0, 0, 0]));

    assert!(matches!(result, Err(FrameError::Empty)));
}

#[test]
fn rejects_frame_over_2_mib_before_reading_body() {
    let length = ((MAX_FRAME_SIZE + 1) as u32).to_be_bytes();
    let result = read_frame::<_, RequestEnvelope>(&mut Cursor::new(length));

    assert!(matches!(result, Err(FrameError::TooLarge { .. })));
}

#[test]
fn rejects_oversized_serialized_message_without_unbounded_buffer() {
    let serialized_items = AtomicUsize::new(0);
    let message = CountedSequence {
        serialized_items: &serialized_items,
        length: MAX_FRAME_SIZE,
    };
    let mut output = Vec::new();
    let result = write_frame(&mut output, &message);

    assert!(matches!(result, Err(FrameError::TooLarge { .. })));
    assert!(output.is_empty());
    assert!(serialized_items.load(Ordering::Relaxed) < message.length);
}

#[test]
fn rejects_truncated_frame() {
    let mut bytes = 5u32.to_be_bytes().to_vec();
    bytes.extend_from_slice(b"{} ");
    let result = read_frame::<_, RequestEnvelope>(&mut Cursor::new(bytes));

    assert!(matches!(result, Err(FrameError::Truncated)));
}

#[test]
fn rejects_malformed_json() {
    let mut bytes = 1u32.to_be_bytes().to_vec();
    bytes.push(b'[');
    let result = read_frame::<_, RequestEnvelope>(&mut Cursor::new(bytes));

    assert!(matches!(result, Err(FrameError::MalformedJson)));
}

#[test]
fn rejects_unknown_protocol_version() {
    let result = validate_protocol_version(PROTOCOL_VERSION + 1);

    assert_eq!(
        result,
        Err(ProtocolError::UnsupportedVersion {
            received: PROTOCOL_VERSION + 1,
            supported: PROTOCOL_VERSION,
        })
    );
}

#[test]
fn response_envelope_types_are_serializable() {
    let response = ResponseEnvelope {
        protocol_version: PROTOCOL_VERSION,
        response: Response::Status(DaemonStatus {
            daemon_version: "0.1.0".to_owned(),
            uptime_seconds: 10,
            capture: CaptureState::Unavailable,
        }),
    };
    let mut bytes = Vec::new();

    write_frame(&mut bytes, &response).unwrap();
    let decoded: ResponseEnvelope = read_frame(&mut Cursor::new(bytes)).unwrap();

    assert_eq!(decoded, response);
}
