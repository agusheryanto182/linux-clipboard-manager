use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::thread;
use std::time::Instant;

use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    CaptureState, DaemonStatus, PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use linux_clipboard_manager::ipc::server::{
    SocketError, bind_daemon_socket, ensure_runtime_directory, handle_client,
    runtime_socket_path_from,
};
use tempfile::{TempDir, tempdir};

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

#[test]
fn status_client_round_trips_with_daemon() {
    let runtime_root = private_tempdir();
    let runtime_dir = ensure_runtime_directory(runtime_root.path()).unwrap();
    let socket_path = runtime_dir.join("daemon.sock");
    let listener = bind_daemon_socket(&socket_path).unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        handle_client(stream, Instant::now()).unwrap();
    });

    let response = request(
        &socket_path,
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            request: Request::Status,
        },
    )
    .unwrap();
    server.join().unwrap();

    assert_eq!(response.protocol_version, PROTOCOL_VERSION);
    assert!(matches!(
        response.response,
        Response::Status(DaemonStatus {
            capture: CaptureState::Unavailable,
            ..
        })
    ));
}

#[test]
fn socket_mode_is_0600() {
    let runtime_root = private_tempdir();
    let runtime_dir = ensure_runtime_directory(runtime_root.path()).unwrap();
    let socket_path = runtime_dir.join("daemon.sock");
    let _listener = bind_daemon_socket(&socket_path).unwrap();
    let metadata = std::fs::symlink_metadata(socket_path).unwrap();

    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
}

#[test]
fn runtime_directory_mode_is_0700() {
    let runtime_root = private_tempdir();
    let runtime_dir = ensure_runtime_directory(runtime_root.path()).unwrap();
    let metadata = std::fs::symlink_metadata(runtime_dir).unwrap();

    assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
}

#[test]
fn active_socket_is_never_unlinked() {
    let runtime_root = private_tempdir();
    let runtime_dir = ensure_runtime_directory(runtime_root.path()).unwrap();
    let socket_path = runtime_dir.join("daemon.sock");
    let _active_listener = bind_daemon_socket(&socket_path).unwrap();
    let before = std::fs::symlink_metadata(&socket_path).unwrap();

    let result = bind_daemon_socket(&socket_path);

    assert!(matches!(result, Err(SocketError::AlreadyRunning(_))));
    let after = std::fs::symlink_metadata(&socket_path).unwrap();
    assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
}

#[test]
fn stale_owned_socket_can_be_recovered() {
    let runtime_root = private_tempdir();
    let runtime_dir = ensure_runtime_directory(runtime_root.path()).unwrap();
    let socket_path = runtime_dir.join("daemon.sock");
    let first_listener = bind_daemon_socket(&socket_path).unwrap();
    drop(first_listener);

    let second_listener = bind_daemon_socket(&socket_path).unwrap();

    assert!(std::fs::symlink_metadata(socket_path).is_ok());
    drop(second_listener);
}

#[test]
fn missing_xdg_runtime_dir_returns_error() {
    let result = runtime_socket_path_from(None);

    assert!(matches!(result, Err(SocketError::MissingRuntimeDirectory)));
}

#[test]
fn symlinked_runtime_directory_is_rejected() {
    let parent = tempdir().unwrap();
    let real_runtime = tempdir().unwrap();
    let symlink = parent.path().join("runtime-link");
    std::os::unix::fs::symlink(real_runtime.path(), &symlink).unwrap();

    let result = ensure_runtime_directory(&symlink);

    assert!(matches!(result, Err(SocketError::UnsafePath(_))));
}

#[test]
fn insecure_runtime_directory_is_rejected() {
    let runtime_root = private_tempdir();
    let runtime_dir = ensure_runtime_directory(runtime_root.path()).unwrap();
    std::fs::set_permissions(&runtime_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    let result = bind_daemon_socket(&runtime_dir.join("daemon.sock"));

    assert!(matches!(result, Err(SocketError::UnsafePath(_))));
}

#[test]
fn non_socket_path_is_not_removed() {
    let runtime_root = private_tempdir();
    let runtime_dir = ensure_runtime_directory(runtime_root.path()).unwrap();
    let socket_path = runtime_dir.join("daemon.sock");
    std::fs::write(&socket_path, b"synthetic sentinel").unwrap();

    let result = bind_daemon_socket(&socket_path);

    assert!(matches!(result, Err(SocketError::UnsafePath(_))));
    assert_eq!(std::fs::read(socket_path).unwrap(), b"synthetic sentinel");
}
