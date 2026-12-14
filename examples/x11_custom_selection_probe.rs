use std::error::Error;
use std::sync::mpsc::sync_channel;
use std::thread;
use std::time::{Duration, Instant};

use linux_clipboard_manager::clipboard::transfer::CaptureEvent;
use linux_clipboard_manager::clipboard::x11::{ClipboardBackend, ClipboardCommand};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property,
    SelectionNotifyEvent, WindowClass,
};

const SELECTION_NAME: &[u8] = b"_JUNIE_TEST_CLIPBOARD";
const INCR_CHUNK_BYTES: usize = 16 * 1024;

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let (backend, control) =
        ClipboardBackend::connect_with_selection(None, "_JUNIE_TEST_CLIPBOARD")?;
    let (captures, received) = sync_channel::<CaptureEvent>(1);
    let backend_thread = thread::spawn(move || backend.run(captures));
    let synthetic_text = vec![b's'; 128 * 1024];

    let (connection, screen_number) = x11rb::connect(None)?;
    let screen = &connection.setup().roots[screen_number];
    let selection = connection.intern_atom(false, SELECTION_NAME)?.reply()?.atom;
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
            &CreateWindowAux::new().event_mask(EventMask::NO_EVENT),
        )?
        .check()?;
    connection
        .set_selection_owner(owner, selection, x11rb::CURRENT_TIME)?
        .check()?;
    connection.flush()?;

    let selection_request = loop {
        if let x11rb::protocol::Event::SelectionRequest(request) = connection.wait_for_event()? {
            break request;
        }
    };
    let incr = connection.intern_atom(false, b"INCR")?.reply()?.atom;
    connection
        .change_window_attributes(
            selection_request.requestor,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
    let announced_length = (synthetic_text.len() as u32).to_ne_bytes();
    connection
        .change_property(
            PropMode::REPLACE,
            selection_request.requestor,
            selection_request.property,
            incr,
            32,
            1,
            &announced_length,
        )?
        .check()?;
    connection
        .send_event(
            false,
            selection_request.requestor,
            EventMask::NO_EVENT,
            SelectionNotifyEvent {
                response_type: 31,
                sequence: 0,
                time: selection_request.time,
                requestor: selection_request.requestor,
                selection: selection_request.selection,
                target: selection_request.target,
                property: selection_request.property,
            },
        )?
        .check()?;
    connection.flush()?;

    let mut offset = 0;
    loop {
        match connection.wait_for_event()? {
            x11rb::protocol::Event::PropertyNotify(event)
                if event.window == selection_request.requestor
                    && event.atom == selection_request.property
                    && event.state == Property::DELETE =>
            {
                if offset < synthetic_text.len() {
                    let end = (offset + INCR_CHUNK_BYTES).min(synthetic_text.len());
                    let chunk = &synthetic_text[offset..end];
                    connection
                        .change_property(
                            PropMode::REPLACE,
                            selection_request.requestor,
                            selection_request.property,
                            selection_request.target,
                            8,
                            chunk.len() as u32,
                            chunk,
                        )?
                        .check()?;
                    offset = end;
                } else {
                    connection
                        .change_property(
                            PropMode::REPLACE,
                            selection_request.requestor,
                            selection_request.property,
                            selection_request.target,
                            8,
                            0,
                            &[],
                        )?
                        .check()?;
                    connection.flush()?;
                    break;
                }
                connection.flush()?;
            }
            _ => {}
        }
    }

    let result = received.recv_timeout(Duration::from_secs(3))?;
    assert_eq!(result.text.as_bytes(), synthetic_text);
    println!(
        "PASS: XFixes captured 128 KiB from an external client using a private synthetic INCR selection."
    );

    let restored_text = vec![b'r'; 128 * 1024];
    control.send(ClipboardCommand::SetClipboardText(String::from_utf8(
        restored_text.clone(),
    )?))?;
    let ownership_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let current_owner = connection.get_selection_owner(selection)?.reply()?.owner;
        if current_owner != 0 && current_owner != owner {
            break;
        }
        if Instant::now() >= ownership_deadline {
            return Err(std::io::Error::other(
                "clipboard backend did not claim the test selection",
            )
            .into());
        }
        thread::sleep(Duration::from_millis(10));
    }

    let restore_property = connection
        .intern_atom(false, b"_JUNIE_TEST_RESTORE_PROPERTY")?
        .reply()?
        .atom;
    let incr = connection.intern_atom(false, b"INCR")?.reply()?.atom;
    let utf8_string = connection.intern_atom(false, b"UTF8_STRING")?.reply()?.atom;
    connection
        .change_window_attributes(
            owner,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
    connection
        .convert_selection(
            owner,
            selection,
            utf8_string,
            restore_property,
            x11rb::CURRENT_TIME,
        )?
        .check()?;
    connection.flush()?;

    loop {
        match connection.wait_for_event()? {
            x11rb::protocol::Event::SelectionNotify(event)
                if event.requestor == owner
                    && event.selection == selection
                    && event.target == utf8_string =>
            {
                break;
            }
            _ => {}
        }
    }
    let header = connection
        .get_property(true, owner, restore_property, 0u32, 0, 1)?
        .reply()?;
    assert_eq!(header.type_, incr);
    assert_eq!(header.format, 32);
    assert_eq!(
        u32::from_ne_bytes(header.value[..4].try_into()?) as usize,
        restored_text.len()
    );

    let mut restored = Vec::with_capacity(restored_text.len());
    loop {
        match connection.wait_for_event()? {
            x11rb::protocol::Event::PropertyNotify(event)
                if event.window == owner
                    && event.atom == restore_property
                    && event.state == Property::NEW_VALUE =>
            {
                let chunk = connection
                    .get_property(true, owner, restore_property, 0u32, 0, 4096)?
                    .reply()?;
                if chunk.value.is_empty() {
                    break;
                }
                assert_eq!(chunk.type_, utf8_string);
                assert_eq!(chunk.format, 8);
                restored.extend_from_slice(&chunk.value);
            }
            _ => {}
        }
    }
    assert_eq!(restored, restored_text);
    println!(
        "PASS: clipboard backend restored 128 KiB through outbound INCR and retained ownership."
    );

    control.send(ClipboardCommand::Shutdown)?;
    backend_thread
        .join()
        .map_err(|_| std::io::Error::other("clipboard X11 thread panicked"))??;
    connection
        .set_selection_owner(0u32, selection, x11rb::CURRENT_TIME)?
        .check()?;
    connection.destroy_window(owner)?.check()?;
    connection.flush()?;
    Ok(())
}
