use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::sync_channel;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use age::secrecy::SecretString;
use linux_clipboard_manager::backup::worker::BackupJobStatus;
use linux_clipboard_manager::backup::writer::decrypt_backup_with_passphrase;
use linux_clipboard_manager::backup::{BackupManager, BackupWorker};
use linux_clipboard_manager::clipboard::x11::{ClipboardCommand, ClipboardControl, X11EventWaker};
use linux_clipboard_manager::config::paths::{ensure_config_directory, ensure_data_directory};
use linux_clipboard_manager::config::settings::SettingsStore;
use linux_clipboard_manager::daemon::DaemonService;
use linux_clipboard_manager::history::{HistoryClient, HistoryStore};
use linux_clipboard_manager::ipc::client::request;
use linux_clipboard_manager::ipc::protocol::{
    IpcSecret, PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use linux_clipboard_manager::ipc::server::{
    ServerError, bind_daemon_socket, ensure_runtime_directory, serve_with_handler,
};
use linux_clipboard_manager::maintenance::scheduler::MaintenanceScheduler;
use mio::{Poll, Token};
use tempfile::{TempDir, tempdir};

const SENTINEL: &str = "synthetic encrypted-backup clipboard sentinel";

struct BackupService {
    _runtime_root: TempDir,
    config_home: TempDir,
    data_home: TempDir,
    backup_directory: TempDir,
    socket_path: PathBuf,
    history: HistoryClient,
    scheduler: MaintenanceScheduler,
    server: Option<JoinHandle<Result<(), ServerError>>>,
    worker: Option<JoinHandle<()>>,
    _commands: std::sync::mpsc::Receiver<ClipboardCommand>,
    _poll: Poll,
}

impl BackupService {
    fn start() -> Self {
        let runtime_root = private_tempdir();
        let config_home = private_tempdir();
        let data_home = private_tempdir();
        let backup_directory = private_tempdir();
        let runtime_directory = ensure_runtime_directory(runtime_root.path()).unwrap();
        let config_directory =
            ensure_config_directory(&config_home.path().join("clipboard")).unwrap();
        let data_directory = ensure_data_directory(&data_home.path().join("clipboard")).unwrap();
        let settings_store = SettingsStore::open(&config_directory).unwrap();
        let mut store = HistoryStore::open(&data_directory.join("history.db")).unwrap();
        store.save_text(SENTINEL, 100).unwrap();
        let (history, worker) = HistoryClient::spawn(store, 16).unwrap();
        let scheduler = MaintenanceScheduler::spawn(history.clone(), false).unwrap();
        let poll = Poll::new().unwrap();
        let waker = X11EventWaker::new(poll.registry(), Token(93)).unwrap();
        let (sender, commands) = sync_channel(16);
        let clipboard = ClipboardControl::new(sender, waker);
        let backup_worker = BackupWorker::spawn(
            BackupManager::new(backup_directory.path().to_path_buf()),
            history.clone(),
            config_directory.clone(),
        )
        .unwrap();
        let service = DaemonService::new_with_scheduler(
            history.clone(),
            clipboard,
            settings_store,
            SettingsStore::open(&config_directory)
                .unwrap()
                .load_or_default()
                .unwrap(),
            Instant::now(),
            scheduler.control(),
        )
        .with_backup_worker(backup_worker);
        let socket_path = runtime_directory.join("daemon.sock");
        let listener = bind_daemon_socket(&socket_path).unwrap();
        let server_path = socket_path.clone();
        let server = thread::spawn(move || {
            let mut service = service;
            serve_with_handler(listener, &server_path, |request| {
                service.handle_request(request)
            })
        });
        Self {
            _runtime_root: runtime_root,
            config_home,
            data_home,
            backup_directory,
            socket_path,
            history,
            scheduler,
            server: Some(server),
            worker: Some(worker),
            _commands: commands,
            _poll: poll,
        }
    }

    fn request(&self, message: Request) -> Response {
        request(
            &self.socket_path,
            RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                request: message,
            },
        )
        .unwrap()
        .response
    }

    fn shutdown(&mut self) {
        let _ = self.request(Request::Shutdown);
        if let Some(server) = self.server.take() {
            server.join().unwrap().unwrap();
        }
        self.scheduler.shutdown();
        self.history.shutdown().unwrap();
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

impl Drop for BackupService {
    fn drop(&mut self) {
        if self.server.is_some() {
            self.shutdown();
        }
    }
}

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

#[test]
fn passphrase_backup_round_trips_over_private_ipc() {
    let mut service = BackupService::start();
    let passphrase = "synthetic passphrase for daemon backup";
    let response = service.request(Request::CreateBackup {
        passphrase: Some(IpcSecret::new(passphrase.to_owned())),
    });
    let job_id = match response {
        Response::BackupStarted { job_id } => job_id,
        response => panic!("unexpected backup response: {response:?}"),
    };
    let status_started = Instant::now();
    assert!(matches!(
        service.request(Request::Status),
        Response::Status(_)
    ));
    assert!(status_started.elapsed() < std::time::Duration::from_secs(1));
    let deadline = Instant::now() + std::time::Duration::from_secs(30);
    let (file_name, bytes) = loop {
        match service.request(Request::BackupStatus { job_id }) {
            Response::BackupStatus {
                status: BackupJobStatus::BackupCreated(receipt),
                ..
            } => break (receipt.file_name, receipt.bytes),
            Response::BackupStatus {
                status: BackupJobStatus::Running,
                ..
            } => {}
            response => panic!("unexpected backup job status: {response:?}"),
        }
        assert!(Instant::now() < deadline, "backup job did not finish");
        thread::sleep(std::time::Duration::from_millis(25));
    };
    let backup_path = service.backup_directory.path().join(&file_name);
    let encrypted = std::fs::read(&backup_path).unwrap();
    assert_eq!(encrypted.len() as u64, bytes);
    assert!(
        !encrypted
            .windows(SENTINEL.len())
            .any(|window| window == SENTINEL.as_bytes())
    );
    let (_, config, database) =
        decrypt_backup_with_passphrase(&encrypted, SecretString::from(passphrase.to_owned()))
            .unwrap();
    assert!(
        config
            .windows(b"global_shortcut".len())
            .any(|window| window == b"global_shortcut")
    );
    assert!(
        database
            .windows(SENTINEL.len())
            .any(|window| window == SENTINEL.as_bytes())
    );
    let listed = Command::new(env!("CARGO_BIN_EXE_clipboard"))
        .args(["backup", "list"])
        .env("XDG_RUNTIME_DIR", service._runtime_root.path())
        .env("XDG_CONFIG_HOME", service.config_home.path())
        .env("XDG_DATA_HOME", service.data_home.path())
        .output()
        .unwrap();
    assert!(listed.status.success());
    assert!(String::from_utf8_lossy(&listed.stdout).contains(&file_name));
    assert!(!String::from_utf8_lossy(&listed.stdout).contains(SENTINEL));
    assert!(
        !service
            .config_home
            .path()
            .join("clipboard/config.toml")
            .exists()
    );
    assert!(
        service
            .data_home
            .path()
            .join("clipboard/history.db")
            .exists()
    );
    service.shutdown();
}
