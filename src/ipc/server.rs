use std::env;
use std::fs::{self, Metadata, Permissions};
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::protocol::{
    CaptureState, DaemonStatus, ErrorCode, FrameError, PROTOCOL_VERSION, ProtocolError, Request,
    RequestEnvelope, Response, ResponseEnvelope, read_frame, validate_protocol_version,
    write_frame,
};

const CLIENT_TIMEOUT: Duration = Duration::from_secs(2);
const APP_DIRECTORY_MODE: u32 = 0o700;
const SOCKET_MODE: u32 = 0o600;

#[derive(Debug)]
pub enum SocketError {
    MissingRuntimeDirectory,
    UnsafePath(PathBuf),
    AlreadyRunning(PathBuf),
    Io(io::Error),
}

impl std::fmt::Display for SocketError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingRuntimeDirectory => {
                formatter.write_str("XDG_RUNTIME_DIR is not set; start from a graphical session")
            }
            Self::UnsafePath(path) => {
                write!(
                    formatter,
                    "refusing unsafe daemon socket path: {}",
                    path.display()
                )
            }
            Self::AlreadyRunning(path) => {
                write!(
                    formatter,
                    "clipboard daemon is already running at {}",
                    path.display()
                )
            }
            Self::Io(_) => formatter.write_str("clipboard daemon socket operation failed"),
        }
    }
}

impl std::error::Error for SocketError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for SocketError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Debug)]
pub enum ServerError {
    Io(io::Error),
    Frame(FrameError),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServerAction {
    Continue,
    Shutdown,
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(_) => formatter.write_str("clipboard daemon IPC I/O failed"),
            Self::Frame(error) => write!(formatter, "invalid IPC request: {error}"),
        }
    }
}

impl std::error::Error for ServerError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Frame(error) => Some(error),
        }
    }
}

impl From<io::Error> for ServerError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<FrameError> for ServerError {
    fn from(error: FrameError) -> Self {
        Self::Frame(error)
    }
}

pub fn runtime_socket_path() -> Result<PathBuf, SocketError> {
    let runtime_dir = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
    runtime_socket_path_from(runtime_dir.as_deref())
}

pub fn runtime_socket_path_from(runtime_dir: Option<&Path>) -> Result<PathBuf, SocketError> {
    let runtime_dir = runtime_dir.ok_or(SocketError::MissingRuntimeDirectory)?;
    if !runtime_dir.is_absolute() {
        return Err(SocketError::UnsafePath(runtime_dir.to_path_buf()));
    }
    Ok(runtime_dir.join("clipboard").join("daemon.sock"))
}

pub fn ensure_runtime_directory(xdg_runtime_dir: &Path) -> Result<PathBuf, SocketError> {
    let runtime_metadata = fs::symlink_metadata(xdg_runtime_dir)?;
    if !runtime_metadata.file_type().is_dir() || runtime_metadata.permissions().mode() & 0o077 != 0
    {
        return Err(SocketError::UnsafePath(xdg_runtime_dir.to_path_buf()));
    }

    let app_directory = xdg_runtime_dir.join("clipboard");
    match fs::symlink_metadata(&app_directory) {
        Ok(metadata) => {
            validate_private_directory(&app_directory, &metadata, runtime_metadata.uid())?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(&app_directory)?;
            fs::set_permissions(&app_directory, Permissions::from_mode(APP_DIRECTORY_MODE))?;
            let metadata = fs::symlink_metadata(&app_directory)?;
            validate_private_directory(&app_directory, &metadata, runtime_metadata.uid())?;
        }
        Err(error) => return Err(SocketError::Io(error)),
    }
    Ok(app_directory)
}

pub fn bind_daemon_socket(path: &Path) -> Result<UnixListener, SocketError> {
    let parent = path
        .parent()
        .ok_or_else(|| SocketError::UnsafePath(path.to_path_buf()))?;
    let parent_metadata = fs::symlink_metadata(parent)?;
    validate_private_directory(parent, &parent_metadata, parent_metadata.uid())?;

    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.file_type().is_socket()
                || metadata.uid() != parent_metadata.uid()
                || metadata.permissions().mode() & 0o777 != SOCKET_MODE
            {
                return Err(SocketError::UnsafePath(path.to_path_buf()));
            }
            match UnixStream::connect(path) {
                Ok(_) => return Err(SocketError::AlreadyRunning(path.to_path_buf())),
                Err(error) if error.kind() == io::ErrorKind::ConnectionRefused => {
                    let current = fs::symlink_metadata(path)?;
                    if !same_socket(&metadata, &current, parent_metadata.uid()) {
                        return Err(SocketError::UnsafePath(path.to_path_buf()));
                    }
                    fs::remove_file(path)?;
                }
                Err(error) => return Err(SocketError::Io(error)),
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(SocketError::Io(error)),
    }

    let listener = UnixListener::bind(path)?;
    if let Err(error) = fs::set_permissions(path, Permissions::from_mode(SOCKET_MODE)) {
        drop(listener);
        let _ = fs::remove_file(path);
        return Err(SocketError::Io(error));
    }
    Ok(listener)
}

pub fn handle_client(
    mut stream: UnixStream,
    started_at: Instant,
) -> Result<ServerAction, ServerError> {
    handle_client_with(&mut stream, &mut |request| {
        Ok(default_response(request, started_at))
    })
}

fn handle_client_with(
    stream: &mut UnixStream,
    handler: &mut impl FnMut(Request) -> Result<Response, ServerError>,
) -> Result<ServerAction, ServerError> {
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    let request: RequestEnvelope = read_frame(stream)?;
    let (response, action) = match validate_protocol_version(request.protocol_version) {
        Err(ProtocolError::UnsupportedVersion { .. }) => (
            Response::Error(ErrorCode::UnsupportedVersion),
            ServerAction::Continue,
        ),
        Ok(()) => match request.request {
            Request::Shutdown => (Response::Pong, ServerAction::Shutdown),
            request => (handler(request)?, ServerAction::Continue),
        },
    };
    let response = ResponseEnvelope {
        protocol_version: PROTOCOL_VERSION,
        response,
    };
    write_frame(stream, &response)?;
    Ok(action)
}

pub fn serve(
    listener: UnixListener,
    started_at: Instant,
    socket_path: &Path,
) -> Result<(), ServerError> {
    serve_with_handler(listener, socket_path, |request| {
        Ok(default_response(request, started_at))
    })
}

pub fn serve_with_handler(
    listener: UnixListener,
    socket_path: &Path,
    mut handler: impl FnMut(Request) -> Result<Response, ServerError>,
) -> Result<(), ServerError> {
    let bound_socket = fs::symlink_metadata(socket_path)?;
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => match handle_client_with(&mut stream, &mut handler) {
                Ok(ServerAction::Shutdown) => {
                    drop(listener);
                    remove_bound_socket(socket_path, &bound_socket)?;
                    return Ok(());
                }
                Ok(ServerAction::Continue) => {}
                Err(error) => eprintln!("clipboardd: rejected IPC connection: {error}"),
            },
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(ServerError::Io(error)),
        }
    }
}

fn default_response(request: Request, started_at: Instant) -> Response {
    match request {
        Request::Ping => Response::Pong,
        Request::Status => Response::Status(DaemonStatus {
            daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
            uptime_seconds: started_at.elapsed().as_secs(),
            capture: CaptureState::Unavailable,
        }),
        _ => Response::Error(ErrorCode::InvalidRequest),
    }
}

fn remove_bound_socket(path: &Path, bound_socket: &Metadata) -> Result<(), ServerError> {
    match fs::symlink_metadata(path) {
        Ok(current) if same_socket(bound_socket, &current, bound_socket.uid()) => {
            fs::remove_file(path)?;
            Ok(())
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ServerError::Io(error)),
    }
}

fn validate_private_directory(
    path: &Path,
    metadata: &Metadata,
    expected_uid: u32,
) -> Result<(), SocketError> {
    if !metadata.file_type().is_dir()
        || metadata.uid() != expected_uid
        || metadata.permissions().mode() & 0o777 != APP_DIRECTORY_MODE
    {
        return Err(SocketError::UnsafePath(path.to_path_buf()));
    }
    Ok(())
}

fn same_socket(before: &Metadata, after: &Metadata, expected_uid: u32) -> bool {
    before.file_type().is_socket()
        && after.file_type().is_socket()
        && before.uid() == expected_uid
        && after.uid() == expected_uid
        && before.dev() == after.dev()
        && before.ino() == after.ino()
}
