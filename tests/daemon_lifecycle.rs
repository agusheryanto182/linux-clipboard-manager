use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::{TempDir, tempdir};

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

fn start_daemon(runtime_dir: &Path, config_home: &Path, data_home: &Path) -> ChildGuard {
    ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_clipboardd"))
            .args(["--test-selection", "_JUNIE_TEST_CLIPBOARD"])
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env("XDG_CONFIG_HOME", config_home)
            .env("XDG_DATA_HOME", data_home)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    )
}

fn wait_for_daemon(child: &mut Child, runtime_dir: &Path, config_home: &Path, data_home: &Path) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if cli_status(runtime_dir, config_home, data_home)
            .status
            .success()
        {
            return;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!("clipboardd exited before binding its socket: {status}");
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("clipboardd did not answer a status request before the test deadline");
}

fn cli_status(runtime_dir: &Path, config_home: &Path, data_home: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_clipboard"))
        .args(["status"])
        .env("XDG_RUNTIME_DIR", runtime_dir)
        .env("XDG_CONFIG_HOME", config_home)
        .env("XDG_DATA_HOME", data_home)
        .output()
        .unwrap()
}

fn wait_for_exit(child: &mut Child) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if child.try_wait().unwrap().is_some() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("clipboardd did not stop after the shutdown request");
}

#[test]
fn daemon_cli_status_single_instance_and_stale_restart() {
    let runtime_dir = private_tempdir();
    let config_home = private_tempdir();
    let data_home = private_tempdir();
    let socket_path = runtime_dir.path().join("clipboard/daemon.sock");
    let mut first = start_daemon(runtime_dir.path(), config_home.path(), data_home.path());
    wait_for_daemon(
        &mut first.0,
        runtime_dir.path(),
        config_home.path(),
        data_home.path(),
    );

    let status = Command::new(env!("CARGO_BIN_EXE_clipboard"))
        .args(["status"])
        .env("XDG_RUNTIME_DIR", runtime_dir.path())
        .env("XDG_CONFIG_HOME", config_home.path())
        .env("XDG_DATA_HOME", data_home.path())
        .output()
        .unwrap();
    assert!(status.status.success());
    assert!(String::from_utf8_lossy(&status.stdout).contains("Recording"));

    let active_socket = std::fs::symlink_metadata(&socket_path).unwrap();
    let second = Command::new(env!("CARGO_BIN_EXE_clipboardd"))
        .args(["--test-selection", "_JUNIE_TEST_CLIPBOARD"])
        .env("XDG_RUNTIME_DIR", runtime_dir.path())
        .env("XDG_CONFIG_HOME", config_home.path())
        .env("XDG_DATA_HOME", data_home.path())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("already running"));
    let socket_after_second_start = std::fs::symlink_metadata(&socket_path).unwrap();
    assert_eq!(
        (active_socket.dev(), active_socket.ino()),
        (
            socket_after_second_start.dev(),
            socket_after_second_start.ino()
        )
    );

    first.0.kill().unwrap();
    first.0.wait().unwrap();
    let mut restarted = start_daemon(runtime_dir.path(), config_home.path(), data_home.path());
    wait_for_daemon(
        &mut restarted.0,
        runtime_dir.path(),
        config_home.path(),
        data_home.path(),
    );
    let restarted_status = cli_status(runtime_dir.path(), config_home.path(), data_home.path());
    assert!(
        restarted_status.status.success(),
        "restart status failed: {}",
        String::from_utf8_lossy(&restarted_status.stderr)
    );

    let stop = Command::new(env!("CARGO_BIN_EXE_clipboard"))
        .args(["daemon", "stop"])
        .env("XDG_RUNTIME_DIR", runtime_dir.path())
        .env("XDG_CONFIG_HOME", config_home.path())
        .env("XDG_DATA_HOME", data_home.path())
        .output()
        .unwrap();
    assert!(stop.status.success());
    assert!(String::from_utf8_lossy(&stop.stdout).contains("stopped"));
    wait_for_exit(&mut restarted.0);
    assert!(!socket_path.exists());
}
