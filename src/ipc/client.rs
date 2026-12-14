use std::io;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use super::protocol::{
    FrameError, ProtocolError, RequestEnvelope, ResponseEnvelope, read_frame,
    validate_protocol_version, write_frame,
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub enum ClientError {
    Io(io::Error),
    Frame(FrameError),
    Protocol(ProtocolError),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(_) => formatter.write_str("cannot communicate with clipboard daemon"),
            Self::Frame(error) => write!(formatter, "invalid clipboard daemon response: {error}"),
            Self::Protocol(error) => write!(formatter, "incompatible clipboard daemon: {error}"),
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Frame(error) => Some(error),
            Self::Protocol(error) => Some(error),
        }
    }
}

impl From<io::Error> for ClientError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<FrameError> for ClientError {
    fn from(error: FrameError) -> Self {
        Self::Frame(error)
    }
}

impl From<ProtocolError> for ClientError {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(error)
    }
}

pub fn request(path: &Path, request: RequestEnvelope) -> Result<ResponseEnvelope, ClientError> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(REQUEST_TIMEOUT))?;
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    write_frame(&mut stream, &request)?;
    let response: ResponseEnvelope = read_frame(&mut stream)?;
    validate_protocol_version(response.protocol_version)?;
    Ok(response)
}
