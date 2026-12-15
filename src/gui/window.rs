use std::cell::RefCell;
use std::error::Error;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;

pub const APPLICATION_ID: &str = "io.github.agusheryanto182.LinuxClipboardManager";

pub fn run_gui_toggle() -> Result<(), Box<dyn Error>> {
    let application = gtk4::Application::builder()
        .application_id(APPLICATION_ID)
        .build();
    let active_window: Rc<RefCell<Option<PopupWindow>>> = Rc::new(RefCell::new(None));
    let window_state = Rc::clone(&active_window);
    application.connect_activate(move |application| {
        let existing_window = window_state
            .borrow()
            .as_ref()
            .map(|popup| popup.window.clone());
        if let Some(window) = existing_window {
            window.close();
            return;
        }

        let window = build_window(application, &window_state);
        let search = window.search.clone();
        window.window.present();
        gtk4::prelude::GtkWindowExt::set_focus(&window.window, Some(&search));
        gtk4::glib::timeout_add_local_once(Duration::from_millis(100), move || {
            search.grab_focus();
        });
        *window_state.borrow_mut() = Some(window);
    });

    let _ = application.run_with_args(&["clipboard"]);
    Ok(())
}

struct PopupWindow {
    window: gtk4::ApplicationWindow,
    search: gtk4::SearchEntry,
}

fn build_window(
    application: &gtk4::Application,
    active_window: &Rc<RefCell<Option<PopupWindow>>>,
) -> PopupWindow {
    install_theme();

    let window = gtk4::ApplicationWindow::builder()
        .application(application)
        .title("Clipboard History")
        .default_width(560)
        .default_height(600)
        .resizable(false)
        .decorated(false)
        .build();
    window.add_css_class("clipboard-window");

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    root.add_css_class("clipboard-content");

    let header = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    header.add_css_class("clipboard-header");
    let title = gtk4::Label::new(Some("Clipboard history"));
    title.add_css_class("clipboard-title");
    title.set_xalign(0.0);
    header.append(&title);

    let close_button = gtk4::Button::with_label("×");
    close_button.add_css_class("clipboard-close");
    let close_window = window.downgrade();
    close_button.connect_clicked(move |_| {
        if let Some(window) = close_window.upgrade() {
            window.close();
        }
    });
    header.append(&close_button);
    root.append(&header);

    let search = gtk4::SearchEntry::builder()
        .placeholder_text("Search clipboard history")
        .build();
    search.add_css_class("clipboard-search");
    root.append(&search);

    let list = gtk4::ListBox::new();
    list.add_css_class("clipboard-list");
    list.set_selection_mode(gtk4::SelectionMode::Single);
    list.set_placeholder(Some(&gtk4::Label::new(Some(
        "History results are in development",
    ))));
    let scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .child(&list)
        .build();
    root.append(&scroll);

    let hints = gtk4::Label::new(Some("Esc Close"));
    hints.add_css_class("clipboard-hints");
    root.append(&hints);
    let status = gtk4::Label::new(Some("Search results and navigation are not connected yet"));
    status.set_xalign(0.0);
    status.add_css_class("clipboard-status");
    root.append(&status);
    window.set_child(Some(&root));
    let key_controller = gtk4::EventControllerKey::new();
    let close_window = window.downgrade();
    key_controller.connect_key_pressed(move |_, key, _, _| {
        if key == gtk4::gdk::Key::Escape {
            if let Some(window) = close_window.upgrade() {
                window.close();
            }
            gtk4::glib::Propagation::Stop
        } else {
            gtk4::glib::Propagation::Proceed
        }
    });
    window.add_controller(key_controller);

    let active_window = Rc::downgrade(active_window);
    window.connect_close_request(move |_| {
        if let Some(active_window) = active_window.upgrade() {
            active_window.borrow_mut().take();
        }
        gtk4::glib::Propagation::Proceed
    });

    PopupWindow { window, search }
}

fn install_theme() {
    let Some(display) = gtk4::gdk::Display::default() else {
        return;
    };
    let provider = gtk4::CssProvider::new();
    provider.load_from_data(include_str!("theme.css"));
    gtk4::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}
