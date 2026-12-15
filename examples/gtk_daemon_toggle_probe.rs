use std::error::Error;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use linux_clipboard_manager::daemon::run_with_paths;
use linux_clipboard_manager::history::{HistoryStore, SaveOutcome};
use linux_clipboard_manager::ipc::client::request as ipc_request;
use linux_clipboard_manager::ipc::protocol::{
    PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use tempfile::{TempDir, tempdir};

struct DaemonGuard {
    socket_path: PathBuf,
    join: Option<thread::JoinHandle<Result<(), Box<dyn Error + Send + Sync>>>>,
}

impl DaemonGuard {
    fn start(runtime_root: &Path, config_directory: &Path, data_directory: &Path) -> Self {
        let runtime_root = runtime_root.to_path_buf();
        let config_directory = config_directory.to_path_buf();
        let data_directory = data_directory.to_path_buf();
        let socket_path = runtime_root.join("clipboard/daemon.sock");
        let join = thread::spawn(move || {
            run_with_paths(
                &runtime_root,
                &config_directory,
                &data_directory,
                "_JUNIE_GUI_TEST_CLIPBOARD",
            )
        });
        Self {
            socket_path,
            join: Some(join),
        }
    }

    fn request(&self, message: Request) -> Result<Response, Box<dyn Error + Send + Sync>> {
        let response = ipc_request(
            &self.socket_path,
            RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                request: message,
            },
        )?;
        Ok(response.response)
    }

    fn wait_until_ready(&mut self) -> Result<(), Box<dyn Error + Send + Sync>> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self
                .join
                .as_ref()
                .is_some_and(thread::JoinHandle::is_finished)
            {
                return Err(std::io::Error::other("synthetic daemon exited during startup").into());
            }
            if matches!(self.request(Request::Status), Ok(Response::Status(_))) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(50));
        }
        Err(std::io::Error::other("synthetic daemon did not become ready").into())
    }

    fn stop(&mut self) -> Result<(), Box<dyn Error + Send + Sync>> {
        if self.join.is_none() {
            return Ok(());
        }
        if !matches!(self.request(Request::Shutdown)?, Response::Pong) {
            return Err(
                std::io::Error::other("unexpected synthetic daemon shutdown response").into(),
            );
        }
        self.join
            .take()
            .unwrap()
            .join()
            .map_err(|_| std::io::Error::other("synthetic daemon thread panicked"))??;
        Ok(())
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

fn clipboard_binary() -> Result<PathBuf, Box<dyn Error + Send + Sync>> {
    if let Some(path) = std::env::var_os("CLIPBOARD_BIN") {
        return Ok(PathBuf::from(path));
    }
    let executable = std::env::current_exe()?;
    let profile_directory = executable
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| std::io::Error::other("cannot locate Cargo profile directory"))?;
    Ok(profile_directory.join("clipboard"))
}

fn start_toggle(binary: &Path, runtime_root: &Path, data_home: &Path) -> ChildGuard {
    ChildGuard(
        Command::new(binary)
            .arg("toggle")
            .env("XDG_RUNTIME_DIR", runtime_root)
            .env("XDG_DATA_HOME", data_home)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    )
}

fn wait_for_exit(child: &mut Child) -> Result<(), Box<dyn Error + Send + Sync>> {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err(std::io::Error::other("clipboard toggle process did not close").into())
}

fn cli_status(binary: &Path, runtime_root: &Path, data_home: &Path) -> Output {
    Command::new(binary)
        .args(["status"])
        .env("XDG_RUNTIME_DIR", runtime_root)
        .env("XDG_DATA_HOME", data_home)
        .output()
        .unwrap()
}

fn run() -> Result<(), Box<dyn Error + Send + Sync>> {
    let runtime_root = private_tempdir();
    let config_home = private_tempdir();
    let data_home = private_tempdir();
    let config_directory = config_home.path().join("clipboard");
    let data_directory = linux_clipboard_manager::config::paths::ensure_data_directory(
        &data_home.path().join("clipboard"),
    )?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let mut store = HistoryStore::open(&data_directory.join("history.db"))?;
    let pinned_id =
        match store.save_text("synthetic pinned entry\nmultiline source", now - 60_000)? {
            SaveOutcome::Inserted(id) => id,
            SaveOutcome::Duplicate(_) => {
                return Err(std::io::Error::other("synthetic seed was duplicate").into());
            }
        };
    store.set_pinned(pinned_id, true)?;
    let long_preview = format!(
        "synthetic long preview starts here\n{}",
        "multiline sample: café 雪\n".repeat(100)
    );
    store.save_text(&long_preview, now - 30_000)?;
    store.save_text("synthetic recent search sample: café 雪", now)?;
    drop(store);
    let binary = clipboard_binary()?;
    if !binary.is_file() {
        return Err(std::io::Error::other(format!(
            "clipboard binary not found at {}; run `cargo build --bin clipboard` first",
            binary.display()
        ))
        .into());
    }

    let mut daemon = DaemonGuard::start(runtime_root.path(), &config_directory, &data_directory);
    daemon.wait_until_ready()?;
    println!(
        "The popup shows pinned, recent, and long synthetic previews for eight seconds; inspect focus/actions."
    );
    let mut first_window = start_toggle(&binary, runtime_root.path(), data_home.path());
    thread::sleep(Duration::from_secs(8));
    match first_window.0.try_wait()? {
        Some(status) if status.success() => {
            println!("Popup closed during the interactive preview; skipping the second toggle.");
        }
        Some(_) => {
            return Err(std::io::Error::other("clipboard popup exited with an error").into());
        }
        None => {
            let mut second_invocation =
                start_toggle(&binary, runtime_root.path(), data_home.path());
            wait_for_exit(&mut second_invocation.0)?;
            wait_for_exit(&mut first_window.0)?;
        }
    }

    let status = cli_status(&binary, runtime_root.path(), data_home.path());
    if !status.status.success() {
        return Err(std::io::Error::other("daemon stopped when the popup closed").into());
    }
    println!("PASS: GTK popup toggled closed while the synthetic daemon remained available.");
    daemon.stop()?;
    Ok(())
}

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    run()
}
