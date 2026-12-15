use std::error::Error;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use linux_clipboard_manager::daemon::run_with_paths;
use linux_clipboard_manager::ipc::client::request as ipc_request;
use linux_clipboard_manager::ipc::protocol::{
    CaptureState, PROTOCOL_VERSION, Request, RequestEnvelope, Response,
};
use tempfile::{TempDir, tempdir};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    SelectionNotifyEvent, WindowClass,
};

const SELECTION_NAME: &str = "_JUNIE_DAEMON_TEST_CLIPBOARD";
const SYNTHETIC_TEXT: &str = "synthetic daemon integration clipboard text";

struct DaemonGuard {
    socket_path: PathBuf,
    join: Option<JoinHandle<Result<(), Box<dyn Error + Send + Sync>>>>,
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

    fn wait_until_ready(&mut self) -> Result<(), Box<dyn Error + Send + Sync>> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.join.as_ref().is_some_and(JoinHandle::is_finished) {
                return Err(std::io::Error::other("clipboard daemon exited during startup").into());
            }
            if matches!(self.request(Request::Status), Ok(Response::Status(_))) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(50));
        }
        Err(std::io::Error::other("clipboard daemon did not become ready").into())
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

    fn stop(&mut self) -> Result<(), Box<dyn Error + Send + Sync>> {
        if self.join.is_none() {
            return Ok(());
        }
        if !matches!(self.request(Request::Shutdown)?, Response::Pong) {
            return Err(std::io::Error::other("unexpected daemon shutdown response").into());
        }
        let join = self.join.take().unwrap();
        join.join()
            .map_err(|_| std::io::Error::other("clipboard daemon thread panicked"))??;
        Ok(())
    }
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if self.join.is_some() {
            let _ = self.stop();
        }
    }
}

fn private_tempdir() -> TempDir {
    let directory = tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    directory
}

fn provide_synthetic_selection(
    connection: &impl Connection,
    owner_window: u32,
    selection: u32,
    utf8_string: u32,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    connection
        .set_selection_owner(owner_window, selection, x11rb::CURRENT_TIME)?
        .check()?;
    connection.flush()?;
    let request = loop {
        if let x11rb::protocol::Event::SelectionRequest(request) = connection.wait_for_event()? {
            break request;
        }
    };
    connection
        .change_property(
            PropMode::REPLACE,
            request.requestor,
            request.property,
            utf8_string,
            8,
            SYNTHETIC_TEXT.len() as u32,
            SYNTHETIC_TEXT.as_bytes(),
        )?
        .check()?;
    connection
        .send_event(
            false,
            request.requestor,
            EventMask::NO_EVENT,
            SelectionNotifyEvent {
                response_type: 31,
                sequence: 0,
                time: request.time,
                requestor: request.requestor,
                selection: request.selection,
                target: request.target,
                property: request.property,
            },
        )?
        .check()?;
    connection.flush()?;
    Ok(())
}

fn read_restored_selection(
    connection: &impl Connection,
    requestor: u32,
    selection: u32,
    utf8_string: u32,
    property: u32,
) -> Result<String, Box<dyn Error + Send + Sync>> {
    connection
        .change_window_attributes(
            requestor,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
    connection
        .convert_selection(
            requestor,
            selection,
            utf8_string,
            property,
            x11rb::CURRENT_TIME,
        )?
        .check()?;
    connection.flush()?;
    let notification = loop {
        if let x11rb::protocol::Event::SelectionNotify(event) = connection.wait_for_event()?
            && event.requestor == requestor
            && event.selection == selection
            && event.target == utf8_string
        {
            break event;
        }
    };
    if notification.property == 0 {
        return Err(std::io::Error::other("restored selection request failed").into());
    }
    let reply = connection
        .get_property(false, requestor, property, utf8_string, 0, 64 * 1024)?
        .reply()?;
    if reply.format != 8 || reply.bytes_after != 0 {
        return Err(std::io::Error::other("unexpected restored selection format").into());
    }
    Ok(String::from_utf8(reply.value)?)
}

fn run() -> Result<(), Box<dyn Error + Send + Sync>> {
    let runtime_root = private_tempdir();
    let config_home = private_tempdir();
    let data_home = private_tempdir();
    let config_directory = config_home.path().join("clipboard");
    let data_directory = data_home.path().join("clipboard");
    let mut daemon = DaemonGuard::start(runtime_root.path(), &config_directory, &data_directory);
    daemon.wait_until_ready()?;

    let (connection, screen_number) = x11rb::connect(None)?;
    let screen = &connection.setup().roots[screen_number];
    let selection = connection
        .intern_atom(false, SELECTION_NAME.as_bytes())?
        .reply()?
        .atom;
    let utf8_string = connection.intern_atom(false, b"UTF8_STRING")?.reply()?.atom;
    let restore_property = connection
        .intern_atom(false, b"_JUNIE_DAEMON_TEST_RESTORE_PROPERTY")?
        .reply()?
        .atom;
    let owner = connection.generate_id()?;
    connection
        .create_window(
            screen.root_depth,
            owner,
            screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &CreateWindowAux::new(),
        )?
        .check()?;

    provide_synthetic_selection(&connection, owner, selection, utf8_string)?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let entry_id = loop {
        match daemon.request(Request::Search {
            query: "daemon".to_owned(),
            offset: 0,
            limit: 10,
        })? {
            Response::Entries(entries) if !entries.is_empty() => break entries[0].id,
            Response::Entries(_) => {}
            response => {
                return Err(std::io::Error::other(format!(
                    "unexpected search response: {response:?}"
                ))
                .into());
            }
        }
        if Instant::now() >= deadline {
            let entry_count = match daemon.request(Request::Page {
                offset: 0,
                limit: 10,
            })? {
                Response::Entries(entries) => entries.len(),
                _ => usize::MAX,
            };
            let capture_state = match daemon.request(Request::Status)? {
                Response::Status(status) => status.capture,
                _ => CaptureState::Unavailable,
            };
            return Err(std::io::Error::other(format!(
                "synthetic capture not found (history entries={entry_count}, capture={capture_state:?})"
            ))
            .into());
        }
        thread::sleep(Duration::from_millis(50));
    };
    match daemon.request(Request::GetText { id: entry_id })? {
        Response::Text(Some(text)) if text == SYNTHETIC_TEXT => {}
        _ => return Err(std::io::Error::other("history text did not round-trip").into()),
    }

    if daemon.request(Request::Restore { id: entry_id })? != Response::Ack {
        return Err(std::io::Error::other("restore request was not acknowledged").into());
    }
    let ownership_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let current_owner = connection.get_selection_owner(selection)?.reply()?.owner;
        if current_owner != 0 && current_owner != owner {
            break;
        }
        if Instant::now() >= ownership_deadline {
            return Err(
                std::io::Error::other("daemon did not take restored selection ownership").into(),
            );
        }
        thread::sleep(Duration::from_millis(10));
    }
    let restored =
        read_restored_selection(&connection, owner, selection, utf8_string, restore_property)?;
    if restored != SYNTHETIC_TEXT {
        return Err(std::io::Error::other("restored text did not match history").into());
    }

    match daemon.request(Request::Page {
        offset: 0,
        limit: 10,
    })? {
        Response::Entries(entries) if entries.len() == 1 => {}
        _ => return Err(std::io::Error::other("restored selection caused a capture loop").into()),
    }
    println!(
        "PASS: daemon captured, persisted, searched, restored, and did not re-capture synthetic text."
    );
    daemon.stop()?;
    connection.destroy_window(owner)?.check()?;
    connection.flush()?;
    Ok(())
}

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    run()
}
