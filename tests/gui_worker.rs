use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use linux_clipboard_manager::backup::{BackupInfo, BackupJobStatus, RestoreReport};
use linux_clipboard_manager::config::settings::AppSettings;
use linux_clipboard_manager::gui::results::{SearchResults, UiResult};
use linux_clipboard_manager::gui::worker::{
    GuiWorker, GuiWorkerError, LatestQueryMailbox, MAX_PENDING_ACTIONS, UiAction, UiActionResponse,
    UiQuery, request_for_query,
};
use linux_clipboard_manager::history::EntrySummary;
use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    IpcSecret, PROTOCOL_VERSION, Request, RequestEnvelope, Response,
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
        offset: 0,
        limit: 20,
        entries: Ok(Vec::new()),
    }));
    assert!(results.apply(UiResult {
        generation: 2,
        offset: 0,
        limit: 20,
        entries: Ok(Vec::new()),
    }));
}

#[test]
fn search_results_append_sequential_pages() {
    let mut results = SearchResults::default();
    results.begin(7);

    assert!(results.apply(UiResult {
        generation: 7,
        offset: 0,
        limit: 2,
        entries: Ok(vec![
            EntrySummary {
                id: 1,
                preview: "first".to_owned(),
                copied_at: 1,
                pinned: true,
            },
            EntrySummary {
                id: 2,
                preview: "second".to_owned(),
                copied_at: 2,
                pinned: false,
            },
        ]),
    }));
    assert!(results.has_more());
    assert!(results.apply(UiResult {
        generation: 7,
        offset: 2,
        limit: 2,
        entries: Ok(vec![EntrySummary {
            id: 3,
            preview: "third".to_owned(),
            copied_at: 3,
            pinned: false,
        }]),
    }));

    assert_eq!(
        results
            .entries()
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert!(!results.has_more());
}

#[test]
fn stale_search_page_is_rejected() {
    let mut results = SearchResults::default();
    results.begin(8);

    assert!(!results.apply(UiResult {
        generation: 7,
        offset: 0,
        limit: 2,
        entries: Ok(vec![EntrySummary {
            id: 1,
            preview: "stale".to_owned(),
            copied_at: 1,
            pinned: false,
        }]),
    }));
    assert!(results.entries().is_empty());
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
                Request::GetText { .. } => {
                    return Ok(Response::Text(Some(
                        "synthetic full text with multiline content\nsecond line".to_owned(),
                    )));
                }
                Request::Restore { .. } => return Ok(Response::Ack),
                Request::GetSettings => return Ok(Response::Settings(AppSettings::default())),
                Request::UpdateSettings { settings } => return Ok(Response::Settings(settings)),
                Request::ListBackups => {
                    return Ok(Response::Backups(vec![BackupInfo {
                        file_name: "backup-123.age".to_owned(),
                        bytes: 456,
                        created_at: 123,
                    }]));
                }
                Request::RestoreBackup { .. } => {
                    return Ok(Response::BackupStarted { job_id: 17 });
                }
                Request::BackupStatus { job_id: 17 } => {
                    return Ok(Response::BackupStatus {
                        job_id: 17,
                        status: BackupJobStatus::Restored(RestoreReport {
                            restored_entries: 4,
                            recovery_backup: "backup-456.age".to_owned(),
                            settings: AppSettings::default(),
                            runtime_controls_applied: true,
                        }),
                    });
                }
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

#[test]
fn worker_page_request_preserves_generation() {
    let (_runtime_root, socket_path, server) = start_ipc_fixture();
    let mut worker = GuiWorker::spawn(socket_path.clone()).unwrap();
    let generation = worker.submit_query("needle".to_owned(), 0, 2).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if worker.try_take_result().is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "GUI worker did not return first page"
        );
        thread::sleep(Duration::from_millis(5));
    }

    worker
        .submit_page(generation, "needle".to_owned(), 2, 2)
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let page = loop {
        if let Some(page) = worker.try_take_result() {
            break page;
        }
        assert!(
            Instant::now() < deadline,
            "GUI worker did not return next page"
        );
        thread::sleep(Duration::from_millis(5));
    };

    assert_eq!(page.generation, generation);
    assert_eq!(page.offset, 2);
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

#[test]
fn action_queue_is_bounded() {
    let mailbox = Arc::new(LatestQueryMailbox::default());
    let mut tickets = Vec::new();
    for id in 0..MAX_PENDING_ACTIONS {
        tickets.push(
            mailbox
                .submit_action(UiAction::Restore { id: id as i64 })
                .unwrap(),
        );
    }

    assert!(matches!(
        mailbox.submit_action(UiAction::Restore { id: 99 }),
        Err(GuiWorkerError::ActionQueueFull {
            max: MAX_PENDING_ACTIONS
        })
    ));
    assert_eq!(tickets.len(), MAX_PENDING_ACTIONS);
}

#[test]
fn action_worker_restores_selected_id() {
    let (_runtime_root, socket_path, server) = start_ipc_fixture();
    let mut worker = GuiWorker::spawn(socket_path.clone()).unwrap();
    let mut ticket = worker.submit_action(UiAction::Restore { id: 11 }).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let response = loop {
        if let Some(result) = ticket.try_take_result() {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "GUI worker did not return action result"
        );
        thread::sleep(Duration::from_millis(5));
    };

    assert_eq!(ticket.id, 1);
    assert_eq!(ticket.action, UiAction::Restore { id: 11 });
    assert_eq!(response, Ok(UiActionResponse::Ack));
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

#[test]
fn action_worker_returns_full_text_for_preview() {
    let (_runtime_root, socket_path, server) = start_ipc_fixture();
    let mut worker = GuiWorker::spawn(socket_path.clone()).unwrap();
    let mut ticket = worker.submit_action(UiAction::GetText { id: 11 }).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let response = loop {
        if let Some(result) = ticket.try_take_result() {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "GUI worker did not return full text"
        );
        thread::sleep(Duration::from_millis(5));
    };

    assert_eq!(
        response,
        Ok(UiActionResponse::Text(Some(
            "synthetic full text with multiline content\nsecond line".to_owned()
        )))
    );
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

#[test]
fn action_worker_loads_and_updates_settings() {
    let (_runtime_root, socket_path, server) = start_ipc_fixture();
    let mut worker = GuiWorker::spawn(socket_path.clone()).unwrap();
    let mut load = worker.submit_action(UiAction::GetSettings).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let loaded = loop {
        if let Some(result) = load.try_take_result() {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "GUI worker did not load settings"
        );
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        loaded,
        Ok(UiActionResponse::Settings(AppSettings::default()))
    );

    let settings = AppSettings {
        max_history_entries: 77,
        ..AppSettings::default()
    };
    let mut update = worker
        .submit_action(UiAction::UpdateSettings {
            settings: settings.clone(),
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let updated = loop {
        if let Some(result) = update.try_take_result() {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "GUI worker did not update settings"
        );
        thread::sleep(Duration::from_millis(5));
    };

    assert_eq!(updated, Ok(UiActionResponse::Settings(settings)));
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

#[test]
fn backup_actions_list_start_and_poll_restore() {
    let (_runtime_root, socket_path, server) = start_ipc_fixture();
    let mut worker = GuiWorker::spawn(socket_path.clone()).unwrap();
    let mut list = worker.submit_action(UiAction::ListBackups).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let listed = loop {
        if let Some(result) = list.try_take_result() {
            break result;
        }
        assert!(
            Instant::now() < deadline,
            "backup list request did not complete"
        );
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        listed,
        Ok(UiActionResponse::Backups(vec![BackupInfo {
            file_name: "backup-123.age".to_owned(),
            bytes: 456,
            created_at: 123,
        }]))
    );

    let mut start = worker
        .submit_action(UiAction::RestoreBackup {
            file_name: "backup-123.age".to_owned(),
            passphrase: Some(IpcSecret::new("synthetic restore passphrase".to_owned())),
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let started = loop {
        if let Some(result) = start.try_take_result() {
            break result;
        }
        assert!(Instant::now() < deadline, "restore request did not start");
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(started, Ok(UiActionResponse::BackupStarted { job_id: 17 }));

    let mut status = worker
        .submit_action(UiAction::BackupStatus { job_id: 17 })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let restored = loop {
        if let Some(result) = status.try_take_result() {
            break result;
        }
        assert!(Instant::now() < deadline, "restore status did not complete");
        thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        restored,
        Ok(UiActionResponse::BackupStatus {
            job_id: 17,
            status: BackupJobStatus::Restored(RestoreReport {
                restored_entries: 4,
                recovery_backup: "backup-456.age".to_owned(),
                settings: AppSettings::default(),
                runtime_controls_applied: true,
            })
        })
    );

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
