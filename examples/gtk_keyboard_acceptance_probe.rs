//! Synthetic GNOME/X11 keyboard acceptance probe for the GTK popup.
//!
//! Uses temporary XDG directories, a private `_JUNIE_KEYBOARD_TEST_CLIPBOARD`
//! selection, and XTEST key events. Before every injected key the probe checks
//! that `_NET_ACTIVE_WINDOW` is the popup owned by the spawned process; if it is
//! not, the probe aborts without sending the key, so no keystroke can reach an
//! unrelated window. The real `CLIPBOARD`/`PRIMARY` selections are never read.

use std::error::Error;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use linux_clipboard_manager::daemon::run_with_paths;
use linux_clipboard_manager::history::HistoryStore;
use linux_clipboard_manager::ipc::client::request as ipc_request;
use linux_clipboard_manager::ipc::protocol::{
    PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use tempfile::{TempDir, tempdir};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask,
    KEY_PRESS_EVENT, KEY_RELEASE_EVENT, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

type ProbeResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

const SELECTION_NAME: &str = "_JUNIE_KEYBOARD_TEST_CLIPBOARD";
const WINDOW_TITLE: &str = "Clipboard History";
const OLDEST: &str = "synthetic keyboard oldest entry";
const MIDDLE: &str = "synthetic keyboard middle entry\nmultiline café 雪";
const NEWEST: &str = "synthetic keyboard newest entry";

const KEYSYM_UP: u32 = 0xff52;
const KEYSYM_DOWN: u32 = 0xff54;
const KEYSYM_RETURN: u32 = 0xff0d;
const KEYSYM_ESCAPE: u32 = 0xff1b;

struct DaemonGuard {
    socket_path: PathBuf,
    join: Option<JoinHandle<ProbeResult<()>>>,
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
                SELECTION_NAME,
            )
        });
        Self {
            socket_path,
            join: Some(join),
        }
    }

    fn request(&self, message: Request) -> ProbeResult<Response> {
        Ok(ipc_request(
            &self.socket_path,
            RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                request: message,
            },
        )?
        .response)
    }

    fn wait_until_ready(&self) -> ProbeResult<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(self.request(Request::Status), Ok(Response::Status(_))) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(50));
        }
        Err(std::io::Error::other("synthetic daemon did not become ready").into())
    }

    fn stop(&mut self) -> ProbeResult<()> {
        if let Some(join) = self.join.take() {
            let _ = self.request(Request::Shutdown);
            join.join()
                .map_err(|_| std::io::Error::other("synthetic daemon thread panicked"))??;
        }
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

struct Atoms {
    active_window: u32,
    wm_name: u32,
    wm_pid: u32,
    utf8_string: u32,
    selection: u32,
    property: u32,
}

struct Desktop {
    connection: RustConnection,
    root: u32,
    requestor: u32,
    atoms: Atoms,
    min_keycode: u8,
    keysyms_per_keycode: u8,
    keysyms: Vec<u32>,
}

impl Desktop {
    fn connect() -> ProbeResult<Self> {
        let (connection, screen_number) = x11rb::connect(None)?;
        let screen = connection.setup().roots[screen_number].clone();
        let intern = |name: &[u8]| -> ProbeResult<u32> {
            Ok(connection.intern_atom(false, name)?.reply()?.atom)
        };
        let atoms = Atoms {
            active_window: intern(b"_NET_ACTIVE_WINDOW")?,
            wm_name: intern(b"_NET_WM_NAME")?,
            wm_pid: intern(b"_NET_WM_PID")?,
            utf8_string: intern(b"UTF8_STRING")?,
            selection: intern(SELECTION_NAME.as_bytes())?,
            property: intern(b"_JUNIE_KEYBOARD_TEST_RESTORE_PROPERTY")?,
        };
        connection
            .xtest_get_version(2, 2)?
            .reply()
            .map_err(|_| std::io::Error::other("XTEST extension is unavailable"))?;
        let requestor = connection.generate_id()?;
        connection
            .create_window(
                screen.root_depth,
                requestor,
                screen.root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                screen.root_visual,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )?
            .check()?;
        let setup = connection.setup();
        let (min_keycode, max_keycode) = (setup.min_keycode, setup.max_keycode);
        let mapping = connection
            .get_keyboard_mapping(min_keycode, max_keycode - min_keycode + 1)?
            .reply()?;
        let _ = connection.change_window_attributes(
            screen.root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
        );
        Ok(Self {
            root: screen.root,
            requestor,
            atoms,
            min_keycode,
            keysyms_per_keycode: mapping.keysyms_per_keycode,
            keysyms: mapping.keysyms,
            connection,
        })
    }

    fn active_window(&self) -> ProbeResult<u32> {
        let reply = self
            .connection
            .get_property(
                false,
                self.root,
                self.atoms.active_window,
                AtomEnum::WINDOW,
                0,
                1,
            )?
            .reply()?;
        Ok(reply.value32().and_then(|mut v| v.next()).unwrap_or(0))
    }

    fn is_popup(&self, window: u32, pid: u32) -> ProbeResult<bool> {
        if window == 0 {
            return Ok(false);
        }
        let name = self
            .connection
            .get_property(
                false,
                window,
                self.atoms.wm_name,
                self.atoms.utf8_string,
                0,
                256,
            )?
            .reply();
        let window_pid = self
            .connection
            .get_property(false, window, self.atoms.wm_pid, AtomEnum::CARDINAL, 0, 1)?
            .reply();
        let (Ok(name), Ok(window_pid)) = (name, window_pid) else {
            return Ok(false);
        };
        Ok(name.value == WINDOW_TITLE.as_bytes()
            && window_pid.value32().and_then(|mut v| v.next()) == Some(pid))
    }

    fn wait_for_focused_popup(&self, pid: u32) -> ProbeResult<u32> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let window = self.active_window()?;
            if self.is_popup(window, pid)? {
                return Ok(window);
            }
            thread::sleep(Duration::from_millis(20));
        }
        Err(std::io::Error::other("popup did not become the active window").into())
    }

    fn keycode(&self, keysym: u32) -> ProbeResult<u8> {
        let per = usize::from(self.keysyms_per_keycode);
        self.keysyms
            .chunks(per)
            .position(|syms| syms.first() == Some(&keysym))
            .and_then(|index| u8::try_from(index + usize::from(self.min_keycode)).ok())
            .ok_or_else(|| std::io::Error::other(format!("no keycode for {keysym:#x}")).into())
    }

    /// Press and release one key only while the spawned popup is focused.
    fn tap(&self, keysym: u32, pid: u32) -> ProbeResult<()> {
        let keycode = self.keycode(keysym)?;
        if !self.is_popup(self.active_window()?, pid)? {
            return Err(std::io::Error::other(
                "popup lost focus; aborted before injecting a key elsewhere",
            )
            .into());
        }
        self.connection
            .xtest_fake_input(KEY_PRESS_EVENT, keycode, 0, self.root, 0, 0, 0)?;
        self.connection
            .xtest_fake_input(KEY_RELEASE_EVENT, keycode, 0, self.root, 0, 0, 0)?;
        self.connection.get_input_focus()?.reply()?;
        thread::sleep(Duration::from_millis(120));
        Ok(())
    }

    fn type_lowercase(&self, text: &str, pid: u32) -> ProbeResult<()> {
        for character in text.chars() {
            if !character.is_ascii_lowercase() {
                return Err(std::io::Error::other("probe types lowercase ASCII only").into());
            }
            self.tap(u32::from(character), pid)?;
        }
        Ok(())
    }

    fn read_private_selection(&self) -> ProbeResult<Option<String>> {
        let owner = self
            .connection
            .get_selection_owner(self.atoms.selection)?
            .reply()?
            .owner;
        if owner == 0 {
            return Ok(None);
        }
        self.connection
            .convert_selection(
                self.requestor,
                self.atoms.selection,
                self.atoms.utf8_string,
                self.atoms.property,
                x11rb::CURRENT_TIME,
            )?
            .check()?;
        self.connection.flush()?;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Some(x11rb::protocol::Event::SelectionNotify(event)) =
                self.connection.poll_for_event()?
                && event.requestor == self.requestor
                && event.selection == self.atoms.selection
            {
                if event.property == 0 {
                    return Ok(None);
                }
                let reply = self
                    .connection
                    .get_property(
                        true,
                        self.requestor,
                        self.atoms.property,
                        self.atoms.utf8_string,
                        0,
                        64 * 1024,
                    )?
                    .reply()?;
                return Ok(Some(String::from_utf8(reply.value)?));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err(std::io::Error::other("private selection did not answer").into())
    }
}

fn private_tempdir() -> ProbeResult<TempDir> {
    let directory = tempdir()?;
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))?;
    Ok(directory)
}

fn clipboard_binary() -> ProbeResult<PathBuf> {
    if let Some(path) = std::env::var_os("CLIPBOARD_BIN") {
        return Ok(PathBuf::from(path));
    }
    let executable = std::env::current_exe()?;
    let profile = executable
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| std::io::Error::other("cannot locate Cargo profile directory"))?;
    Ok(profile.join("clipboard"))
}

struct Session<'a> {
    binary: &'a Path,
    runtime: &'a Path,
    config: &'a Path,
    data: &'a Path,
}

impl Session<'_> {
    fn open_popup(&self) -> ProbeResult<ChildGuard> {
        Ok(ChildGuard(
            Command::new(self.binary)
                .arg("toggle")
                .env("XDG_RUNTIME_DIR", self.runtime)
                .env("XDG_CONFIG_HOME", self.config)
                .env("XDG_DATA_HOME", self.data)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        ))
    }
}

fn wait_for_exit(child: &mut Child, what: &str) -> ProbeResult<()> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(());
            }
            return Err(
                std::io::Error::other(format!("{what}: popup exited with {status}")).into(),
            );
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err(std::io::Error::other(format!("{what}: popup did not close")).into())
}

fn wait_for_focus_change(desktop: &Desktop, popup: u32) -> ProbeResult<u32> {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let window = desktop.active_window()?;
        if window != popup {
            return Ok(window);
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(popup)
}

fn check(name: &str, passed: bool, failures: &mut Vec<String>) {
    println!("{} {name}", if passed { "PASS" } else { "FAIL" });
    if !passed {
        failures.push(name.to_owned());
    }
}

fn run() -> ProbeResult<()> {
    let runtime = private_tempdir()?;
    let config = private_tempdir()?;
    let data = private_tempdir()?;
    let config_directory = config.path().join("clipboard");
    let data_directory = linux_clipboard_manager::config::paths::ensure_data_directory(
        &data.path().join("clipboard"),
    )?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as i64;
    let mut store = HistoryStore::open(&data_directory.join("history.db"))?;
    store.save_text(OLDEST, now - 60_000)?;
    store.save_text(MIDDLE, now - 30_000)?;
    store.save_text(NEWEST, now)?;
    drop(store);

    let binary = clipboard_binary()?;
    if !binary.is_file() {
        return Err(std::io::Error::other(format!(
            "clipboard binary not found at {}; build it first",
            binary.display()
        ))
        .into());
    }
    let mut daemon = DaemonGuard::start(runtime.path(), &config_directory, &data_directory);
    daemon.wait_until_ready()?;
    let desktop = Desktop::connect()?;
    let session = Session {
        binary: &binary,
        runtime: runtime.path(),
        config: config.path(),
        data: data.path(),
    };
    let mut failures = Vec::new();
    let previous = desktop.active_window()?;

    // 1. Arrow navigation + Enter restores the selected entry and closes.
    let mut popup = session.open_popup()?;
    let pid = popup.0.id();
    let started = Instant::now();
    let popup_window = desktop.wait_for_focused_popup(pid)?;
    println!(
        "INFO popup focused {} ms after spawn",
        started.elapsed().as_millis()
    );
    check("popup receives keyboard focus on open", true, &mut failures);
    thread::sleep(Duration::from_millis(400));
    desktop.tap(KEYSYM_DOWN, pid)?;
    desktop.tap(KEYSYM_DOWN, pid)?;
    desktop.tap(KEYSYM_UP, pid)?;
    desktop.tap(KEYSYM_RETURN, pid)?;
    wait_for_exit(&mut popup.0, "arrow restore")?;
    check("Enter closes the popup after restore", true, &mut failures);
    let restored = desktop.read_private_selection()?;
    check(
        "Down, Down, Up, Enter restores the second entry (multiline/Unicode intact)",
        restored.as_deref() == Some(MIDDLE),
        &mut failures,
    );
    let after = wait_for_focus_change(&desktop, popup_window)?;
    check(
        "focus returns to the previously active window",
        after == previous,
        &mut failures,
    );

    // 2. Typing filters results; Enter restores the single match.
    let mut popup = session.open_popup()?;
    let pid = popup.0.id();
    desktop.wait_for_focused_popup(pid)?;
    thread::sleep(Duration::from_millis(400));
    desktop.type_lowercase("oldest", pid)?;
    thread::sleep(Duration::from_millis(400));
    desktop.tap(KEYSYM_RETURN, pid)?;
    wait_for_exit(&mut popup.0, "search restore")?;
    let restored = desktop.read_private_selection()?;
    check(
        "typed search goes to the search field and Enter restores the match",
        restored.as_deref() == Some(OLDEST),
        &mut failures,
    );

    // 3. Escape closes without restoring anything new.
    let mut popup = session.open_popup()?;
    let pid = popup.0.id();
    desktop.wait_for_focused_popup(pid)?;
    thread::sleep(Duration::from_millis(400));
    desktop.tap(KEYSYM_DOWN, pid)?;
    desktop.tap(KEYSYM_ESCAPE, pid)?;
    wait_for_exit(&mut popup.0, "escape")?;
    let restored = desktop.read_private_selection()?;
    check(
        "Escape closes without changing the restored selection",
        restored.as_deref() == Some(OLDEST),
        &mut failures,
    );

    match daemon.request(Request::Status)? {
        Response::Status(_) => check("daemon survives popup sessions", true, &mut failures),
        _ => check("daemon survives popup sessions", false, &mut failures),
    }
    daemon.stop()?;
    if failures.is_empty() {
        println!("PASS: all keyboard acceptance checks");
        Ok(())
    } else {
        Err(std::io::Error::other(format!("failed checks: {}", failures.join("; "))).into())
    }
}

fn main() -> ProbeResult<()> {
    run()
}
