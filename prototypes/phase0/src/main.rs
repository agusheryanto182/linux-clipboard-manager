use std::error::Error;
use std::time::Duration;

use gtk4::prelude::*;
use rusqlite::Connection as SqliteConnection;
use rusqlite::backup::Backup;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property,
    SelectionNotifyEvent, WindowClass,
};

fn check_sqlite() -> Result<(), Box<dyn Error>> {
    let database = SqliteConnection::open_in_memory()?;
    let version: String = database.query_row("SELECT sqlite_version()", [], |row| row.get(0))?;
    let fts5: bool = database.query_row(
        "SELECT sqlite_compileoption_used('ENABLE_FTS5')",
        [],
        |row| row.get(0),
    )?;
    assert!(fts5, "system SQLite must include FTS5");
    database
        .execute_batch("CREATE VIRTUAL TABLE entries_fts USING fts5(body, tokenize='trigram');")?;
    database.execute(
        "INSERT INTO entries_fts(body) VALUES (?1)",
        ["Unicode café\nneedle inside synthetic data"],
    )?;
    let hits: i64 = database.query_row(
        "SELECT count(*) FROM entries_fts WHERE body MATCH ?1",
        ["\"eedle\""],
        |row| row.get(0),
    )?;
    assert_eq!(hits, 1);

    let mut snapshot = SqliteConnection::open_in_memory()?;
    Backup::new(&database, &mut snapshot)?.run_to_completion(5, Duration::ZERO, None)?;
    let snapshot_hits: i64 = snapshot.query_row(
        "SELECT count(*) FROM entries_fts WHERE body MATCH ?1",
        ["\"eedle\""],
        |row| row.get(0),
    )?;
    assert_eq!(snapshot_hits, 1);
    let serialized = snapshot.serialize(rusqlite::MAIN_DB)?;
    assert!(!serialized.is_empty());
    println!(
        "PASS: system SQLite {version} supports FTS5 trigram substring search, online backup, and in-memory serialization."
    );
    Ok(())
}

fn check_backup_primitives() -> Result<(), Box<dyn Error>> {
    let plaintext = vec![b's'; 128 * 1024];
    let identity = age::x25519::Identity::generate();
    let recipient = identity.to_public();
    let encrypted = age::encrypt(&recipient, &plaintext)?;
    let decrypted = age::decrypt(&identity, &encrypted)?;
    assert_eq!(decrypted, plaintext);

    let wrong_identity = age::x25519::Identity::generate();
    assert!(age::decrypt(&wrong_identity, &encrypted).is_err());

    let compressed = zstd::encode_all(plaintext.as_slice(), 3)?;
    let decompressed = zstd::decode_all(compressed.as_slice())?;
    assert_eq!(decompressed, plaintext);
    println!(
        "PASS: age authenticated encryption and system Zstandard round-tripped synthetic data."
    );
    Ok(())
}

fn check_gtk() -> Result<(), Box<dyn Error>> {
    gtk4::init()?;
    let application = gtk4::Application::builder()
        .application_id("org.junie.Phase0Probe")
        .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.register(None::<&gtk4::gio::Cancellable>)?;
    let window = gtk4::ApplicationWindow::builder()
        .application(&application)
        .title("Phase 0 GTK probe")
        .default_width(480)
        .default_height(240)
        .build();
    window.set_decorated(false);
    let search = gtk4::SearchEntry::builder()
        .placeholder_text("Synthetic history search")
        .build();
    window.set_child(Some(&search));
    window.present();

    let main_loop = gtk4::glib::MainLoop::new(None, false);
    let focus_window = window.clone();
    let focus_search = search.clone();
    gtk4::glib::timeout_add_local_once(Duration::from_millis(100), move || {
        gtk4::prelude::GtkWindowExt::set_focus(&focus_window, Some(&focus_search));
        focus_search.grab_focus();
    });
    let timeout_loop = main_loop.clone();
    gtk4::glib::timeout_add_local_once(Duration::from_millis(500), move || timeout_loop.quit());
    main_loop.run();

    let visible = window.is_visible();
    let active = window.is_active();
    let search_widget = search.clone().upcast::<gtk4::Widget>();
    let focused_widget = gtk4::prelude::GtkWindowExt::focus(&window);
    let search_focused = focused_widget
        .as_ref()
        .is_some_and(|focus| focus == &search_widget || focus.is_ancestor(&search_widget));
    let focused_widget_name = focused_widget
        .map(|focus| focus.type_().name().to_owned())
        .unwrap_or_else(|| "none".to_owned());
    window.close();
    println!(
        "GTK probe: visible={visible}, search_focused={search_focused}, focused_widget={focused_widget_name}"
    );
    println!("GTK window-manager active state: {active}");
    assert!(visible && search_focused);
    Ok(())
}

fn check_xfixes_incr() -> Result<(), Box<dyn Error>> {
    const CHUNK_SIZE: usize = 16 * 1024;
    let (connection, screen_number) = x11rb::connect(None)?;
    let screen = &connection.setup().roots[screen_number];
    let selection = connection
        .intern_atom(false, b"_JUNIE_PHASE0_SYNTHETIC_SELECTION")?
        .reply()?
        .atom;
    let owner = connection.generate_id()?;
    let requestor = connection.generate_id()?;
    for window in [owner, requestor] {
        connection
            .create_window(
                screen.root_depth,
                window,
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
    }
    let xfixes_version = connection.xfixes_query_version(5, 0)?.reply()?;
    println!(
        "XFixes server version: {}.{}",
        xfixes_version.major_version, xfixes_version.minor_version
    );
    connection
        .xfixes_select_selection_input(
            screen.root,
            selection,
            SelectionEventMask::SET_SELECTION_OWNER,
        )?
        .check()?;
    connection.flush()?;
    connection
        .set_selection_owner(owner, selection, x11rb::CURRENT_TIME)?
        .check()?;

    match connection.wait_for_event()? {
        Event::XfixesSelectionNotify(event) if event.selection == selection => println!(
            "PASS: x11rb received an XFixes selection-owner notification for a synthetic, non-CLIPBOARD selection."
        ),
        event => return Err(format!("unexpected X11 event: {event:?}").into()),
    }
    assert_eq!(
        connection.get_selection_owner(selection)?.reply()?.owner,
        owner
    );

    let target = connection.intern_atom(false, b"UTF8_STRING")?.reply()?.atom;
    let property = connection
        .intern_atom(false, b"_JUNIE_PHASE0_SYNTHETIC_PROPERTY")?
        .reply()?
        .atom;
    let incr = connection.intern_atom(false, b"INCR")?.reply()?.atom;
    let text = vec![b's'; 128 * 1024];
    connection
        .change_window_attributes(
            requestor,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?
        .check()?;
    connection
        .convert_selection(requestor, selection, target, property, x11rb::CURRENT_TIME)?
        .check()?;
    connection.flush()?;

    let request = match connection.wait_for_event()? {
        Event::SelectionRequest(request) => request,
        event => return Err(format!("unexpected X11 event: {event:?}").into()),
    };
    let transfer_length = (text.len() as u32).to_ne_bytes();
    connection
        .change_property(
            PropMode::REPLACE,
            request.requestor,
            request.property,
            incr,
            32,
            1,
            &transfer_length,
        )?
        .check()?;
    let notification = SelectionNotifyEvent {
        response_type: 31,
        sequence: 0,
        time: request.time,
        requestor: request.requestor,
        selection: request.selection,
        target: request.target,
        property: request.property,
    };
    connection
        .send_event(false, request.requestor, EventMask::NO_EVENT, notification)?
        .check()?;
    connection.flush()?;

    loop {
        match connection.wait_for_event()? {
            Event::SelectionNotify(event) if event.property == property => break,
            Event::PropertyNotify(_) => {}
            event => return Err(format!("unexpected X11 event: {event:?}").into()),
        }
    }
    let header = connection
        .get_property(true, requestor, property, 0u32, 0, 1)?
        .reply()?;
    assert_eq!(header.type_, incr);
    assert_eq!(header.format, 32);
    assert_eq!(header.value, transfer_length);

    let mut received = Vec::with_capacity(text.len());
    let mut offset = 0;
    loop {
        match connection.wait_for_event()? {
            Event::PropertyNotify(event) if event.window == requestor && event.atom == property => {
                match event.state {
                    Property::DELETE if offset < text.len() => {
                        let end = (offset + CHUNK_SIZE).min(text.len());
                        let chunk = &text[offset..end];
                        connection
                            .change_property(
                                PropMode::REPLACE,
                                requestor,
                                property,
                                target,
                                8,
                                chunk.len() as u32,
                                chunk,
                            )?
                            .check()?;
                        offset = end;
                        connection.flush()?;
                    }
                    Property::DELETE => {
                        connection
                            .change_property(
                                PropMode::REPLACE,
                                requestor,
                                property,
                                target,
                                8,
                                0,
                                &[],
                            )?
                            .check()?;
                        connection.flush()?;
                    }
                    Property::NEW_VALUE => {
                        let chunk = connection
                            .get_property(true, requestor, property, 0u32, 0, 4096)?
                            .reply()?;
                        if chunk.value.is_empty() {
                            break;
                        }
                        assert_eq!(chunk.type_, target);
                        assert_eq!(chunk.format, 8);
                        received.extend_from_slice(&chunk.value);
                    }
                    _ => return Err(format!("unexpected property state: {:?}", event.state).into()),
                }
            }
            Event::PropertyNotify(_) => {}
            event => return Err(format!("unexpected X11 event: {event:?}").into()),
        }
    }
    assert_eq!(received, text);
    println!(
        "PASS: synthetic X11 selection ownership and 128 KiB INCR transfer round-tripped exactly."
    );

    connection
        .set_selection_owner(0u32, selection, x11rb::CURRENT_TIME)?
        .check()?;
    connection.destroy_window(owner)?.check()?;
    connection.destroy_window(requestor)?.check()?;
    connection.flush()?;
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    check_sqlite()?;
    check_backup_primitives()?;
    check_gtk()?;
    check_xfixes_incr()?;
    Ok(())
}
