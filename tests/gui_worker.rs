use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use linux_clipboard_manager::gui::results::{SearchResults, UiResult};
use linux_clipboard_manager::gui::worker::{
    GuiWorker, GuiWorkerError, LatestQueryMailbox, UiQuery, request_for_query,
};
use linux_clipboard_manager::history::EntrySummary;
use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use linux_clipboard_manager::ipc::server::{
    ServerError, bind_daemon_socket, ensure_runtime_directory, serve_with_handler,
};
use tempfile::{TempDir, tempdir};

fn query(generation: u64, query: &str) -> UiQuery {
    UiQuery {
        generation,
        query: query.to_owned(),
        offset: 0,
        limit: 20,
    }
}

#[test]
fn latest_query_replaces_pending_query() {
    let mailbox = LatestQueryMailbox::default();
    mailbox.submit(query(1, "old")).unwrap();
    mailbox.submit(query(2, "new")).unwrap();

    assert_eq!(mailbox.try_take(), Some(query(2, "new")));
    assert_eq!(mailbox.try_take(), None);
}

#[test]
fn stale_generation_is_not_rendered() {
    let mut results = SearchResults::default();
    results.begin(2);

    assert!(!results.apply(UiResult {
        generation: 1,
        entries: Ok(Vec::new()),
    }));
    assert!(results.apply(UiResult {
        generation: 2,
        entries: Ok(Vec::new()),
    }));
}

#[test]
fn empty_query_requests_page() {
    assert_eq!(
        request_for_query(String::new(), 5, 20).unwrap(),
        Request::Page {
            offset: 5,
            limit: 20
        }
    );
}

#[test]
fn nonempty_query_requests_search() {
    assert_eq!(
        request_for_query("needle".to_owned(), 3, 10).unwrap(),
        Request::Search {
            query: "needle".to_owned(),
            offset: 3,
            limit: 10
        }
    );
}

#[test]
fn page_request_is_bounded() {
    assert!(matches!(
        request_for_query("".to_owned(), 0, 101),
        Err(GuiWorkerError::InvalidPageSize {
            requested: 101,
            max: 100
        })
    ));
}

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

fn start_ipc_fixture() -> (
    TempDir,
    PathBuf,
    thread::JoinHandle<Result<(), ServerError>>,
) {
    let runtime_root = private_tempdir();
    let runtime_directory = ensure_runtime_directory(runtime_root.path()).unwrap();
    let socket_path = runtime_directory.join("daemon.sock");
    let listener = bind_daemon_socket(&socket_path).unwrap();
    let server_path = socket_path.clone();
    let server = thread::spawn(move || {
        serve_with_handler(listener, &server_path, |request| {
            let entries = match request {
                Request::Page { .. } => vec![EntrySummary {
                    id: 11,
                    preview: "synthetic page entry".to_owned(),
                    copied_at: 100,
                    pinned: false,
                }],
                Request::Search { query, .. } => vec![EntrySummary {
                    id: 12,
                    preview: query,
                    copied_at: 101,
                    pinned: true,
                }],
                _ => {
                    return Ok(Response::Error(
                        linux_clipboard_manager::ipc::protocol::ErrorCode::InvalidRequest,
                    ));
                }
            };
            Ok(Response::Entries(entries))
        })
    });
    (runtime_root, socket_path, server)
}

#[test]
fn worker_queries_over_isolated_ipc() {
    let (_runtime_root, socket_path, server) = start_ipc_fixture();
    let mut worker = GuiWorker::spawn(socket_path.clone()).unwrap();
    let generation = worker
        .submit_query("synthetic needle".to_owned(), 0, 20)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let result = loop {
        if let Some(result) = worker.try_take_result() {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "GUI worker did not return results"
        );
        thread::sleep(Duration::from_millis(5));
    };

    assert_eq!(result.generation, generation);
    assert!(matches!(
        result.entries,
        Ok(entries) if entries.len() == 1 && entries[0].preview == "synthetic needle"
    ));
    worker.shutdown();
    let shutdown = request(
        &socket_path,
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            request: Request::Shutdown,
        },
    )
    .unwrap();
    assert_eq!(shutdown.response, Response::Pong);
    server.join().unwrap().unwrap();
}
