use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use linux_clipboard_manager::clipboard::transfer::CaptureEvent;
use linux_clipboard_manager::clipboard::x11::{ClipboardCommand, ClipboardControl, X11EventWaker};
use linux_clipboard_manager::config::paths::ensure_data_directory;
use linux_clipboard_manager::daemon::DaemonService;
use linux_clipboard_manager::history::{HistoryClient, HistoryStore};
use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    CaptureState, PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use linux_clipboard_manager::ipc::server::{
    ServerError, bind_daemon_socket, ensure_runtime_directory, serve_with_handler,
};
use mio::{Poll, Token};
use tempfile::{TempDir, tempdir};

struct RunningServer {
    socket_path: PathBuf,
    join: Option<JoinHandle<Result<(), ServerError>>>,
}

impl RunningServer {
    fn stop(&mut self) {
        if let Some(join) = self.join.take() {
            let _ = request(
                &self.socket_path,
                RequestEnvelope {
                    protocol_version: PROTOCOL_VERSION,
                    request: Request::Shutdown,
                },
            );
            let _ = join.join();
        }
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

fn test_clipboard_control() -> (ClipboardControl, Receiver<ClipboardCommand>, Poll) {
    let poll = Poll::new().unwrap();
    let waker = X11EventWaker::new(poll.registry(), Token(31)).unwrap();
    let (sender, receiver) = sync_channel(4);
    (ClipboardControl::new(sender, waker), receiver, poll)
}

fn start_server(runtime_root: &Path, service: DaemonService) -> RunningServer {
    let runtime_dir = ensure_runtime_directory(runtime_root).unwrap();
    let socket_path = runtime_dir.join("daemon.sock");
    let listener = bind_daemon_socket(&socket_path).unwrap();
    let server_path = socket_path.clone();
    let join = thread::spawn(move || {
        let mut service = service;
        serve_with_handler(listener, &server_path, |request| {
            service.handle_request(request)
        })
    });
    RunningServer {
        socket_path,
        join: Some(join),
    }
}

fn ipc_request(path: &Path, message: Request) -> Response {
    request(
        path,
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            request: message,
        },
    )
    .unwrap()
    .response
}

fn capture(text: &str, observed_at: i64, generation: u64) -> CaptureEvent {
    CaptureEvent {
        owner: 123,
        observed_at,
        generation,
        text: text.to_owned(),
    }
}

#[test]
fn daemon_status_reports_capture_state() {
    let runtime_root = private_tempdir();
    let data_home = private_tempdir();
    let data_dir = ensure_data_directory(&data_home.path().join("clipboard")).unwrap();
    let store = HistoryStore::open(&data_dir.join("history.db")).unwrap();
    let (history, worker) = HistoryClient::spawn(store, 16).unwrap();
    let (clipboard, _commands, _poll) = test_clipboard_control();
    let service = DaemonService::new(history.clone(), clipboard, Instant::now());
    let mut server = start_server(runtime_root.path(), service);

    let response = ipc_request(&server.socket_path, Request::Status);

    assert!(
        matches!(response, Response::Status(status) if status.capture == CaptureState::Recording)
    );
    server.stop();
    history.shutdown().unwrap();
    worker.join().unwrap();
}

#[test]
fn capture_persists_and_searches_through_ipc() {
    let runtime_root = private_tempdir();
    let data_home = private_tempdir();
    let data_dir = ensure_data_directory(&data_home.path().join("clipboard")).unwrap();
    let store = HistoryStore::open(&data_dir.join("history.db")).unwrap();
    let (history, worker) = HistoryClient::spawn(store, 16).unwrap();
    let (clipboard, _commands, _poll) = test_clipboard_control();
    let service = DaemonService::new(history.clone(), clipboard, Instant::now());
    let mut server = start_server(runtime_root.path(), service);
    history
        .try_capture(capture("synthetic needle in haystack", 100, 1))
        .unwrap();

    let response = ipc_request(
        &server.socket_path,
        Request::Search {
            query: "needle".to_owned(),
            offset: 0,
            limit: 10,
        },
    );

    match response {
        Response::Entries(entries) => {
            assert_eq!(entries.len(), 1);
            assert!(entries[0].preview.contains("needle"));
        }
        response => panic!("unexpected search response: {response:?}"),
    }
    server.stop();
    history.shutdown().unwrap();
    worker.join().unwrap();
}

#[test]
fn restore_command_does_not_create_capture_loop() {
    let runtime_root = private_tempdir();
    let data_home = private_tempdir();
    let data_dir = ensure_data_directory(&data_home.path().join("clipboard")).unwrap();
    let store = HistoryStore::open(&data_dir.join("history.db")).unwrap();
    let (history, worker) = HistoryClient::spawn(store, 16).unwrap();
    let (clipboard, commands, _poll) = test_clipboard_control();
    let service = DaemonService::new(history.clone(), clipboard, Instant::now());
    let mut server = start_server(runtime_root.path(), service);
    history
        .try_capture(capture("synthetic restored text", 100, 1))
        .unwrap();
    let entries = history.page(0, 10).unwrap();
    assert_eq!(entries.len(), 1);

    let response = ipc_request(&server.socket_path, Request::Restore { id: entries[0].id });

    assert_eq!(response, Response::Ack);
    assert!(matches!(
        commands.recv().unwrap(),
        ClipboardCommand::SetClipboardText(text) if text == "synthetic restored text"
    ));
    assert_eq!(history.page(0, 10).unwrap().len(), 1);
    server.stop();
    history.shutdown().unwrap();
    worker.join().unwrap();
}

#[test]
fn daemon_restarts_with_history_persisted() {
    let runtime_root = private_tempdir();
    let data_home = private_tempdir();
    let data_dir = ensure_data_directory(&data_home.path().join("clipboard")).unwrap();
    let database_path = data_dir.join("history.db");

    let store = HistoryStore::open(&database_path).unwrap();
    let (history, worker) = HistoryClient::spawn(store, 16).unwrap();
    let (clipboard, _commands, _poll) = test_clipboard_control();
    let service = DaemonService::new(history.clone(), clipboard, Instant::now());
    let mut server = start_server(runtime_root.path(), service);
    history
        .try_capture(capture("persist across restart", 100, 1))
        .unwrap();
    assert_eq!(history.page(0, 10).unwrap().len(), 1);
    server.stop();
    history.shutdown().unwrap();
    worker.join().unwrap();

    let store = HistoryStore::open(&database_path).unwrap();
    let (history, worker) = HistoryClient::spawn(store, 16).unwrap();
    let (clipboard, _commands, _poll) = test_clipboard_control();
    let service = DaemonService::new(history.clone(), clipboard, Instant::now());
    let mut restarted_server = start_server(runtime_root.path(), service);
    let response = ipc_request(
        &restarted_server.socket_path,
        Request::Page {
            offset: 0,
            limit: 10,
        },
    );

    assert!(matches!(
        response,
        Response::Entries(entries) if entries.len() == 1 && entries[0].preview == "persist across restart"
    ));
    restarted_server.stop();
    history.shutdown().unwrap();
    worker.join().unwrap();
}
