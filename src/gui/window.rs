use std::cell::RefCell;
use std::collections::HashMap;
use std::error::Error;
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gtk4::prelude::*;

use linux_clipboard_manager::gui::model::SelectionModel;
use linux_clipboard_manager::gui::results::SearchResults;
use linux_clipboard_manager::gui::worker::GuiWorker;
use linux_clipboard_manager::history::EntrySummary;
use linux_clipboard_manager::ipc::server::runtime_socket_path;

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
        if let Some(popup) = window_state.borrow_mut().as_mut() {
            popup.submit_query(String::new());
        }
        let state = Rc::downgrade(&window_state);
        let _ = gtk4::glib::timeout_add_local(Duration::from_millis(25), move || {
            let Some(state) = state.upgrade() else {
                return gtk4::glib::ControlFlow::Break;
            };
            let mut active_window = state.borrow_mut();
            let Some(popup) = active_window.as_mut() else {
                return gtk4::glib::ControlFlow::Break;
            };
            popup.poll_results();
            gtk4::glib::ControlFlow::Continue
        });
    });

    let _ = application.run_with_args(&["clipboard"]);
    Ok(())
}

struct PopupWindow {
    window: gtk4::ApplicationWindow,
    search: gtk4::SearchEntry,
    list: gtk4::ListBox,
    status: gtk4::Label,
    selection: SelectionModel,
    results: SearchResults,
    rows: HashMap<i64, gtk4::ListBoxRow>,
    worker: Option<GuiWorker>,
}

impl PopupWindow {
    fn submit_query(&mut self, query: String) {
        let Some(worker) = &self.worker else {
            self.status.set_text("Daemon unavailable");
            return;
        };
        match worker.submit_query(query, 0, 20) {
            Ok(generation) => {
                self.results.begin(generation);
                self.selection.replace(&[]);
                self.render_entries(&[]);
                self.status.set_text("Searching…");
            }
            Err(error) => self.status.set_text(&error.to_string()),
        }
    }

    fn poll_results(&mut self) {
        loop {
            let result = self
                .worker
                .as_ref()
                .and_then(|worker| worker.try_take_result());
            let Some(result) = result else {
                break;
            };
            if !self.results.apply(result) {
                continue;
            }
            let entries = self.results.entries().to_vec();
            self.selection
                .replace(&entries.iter().map(|entry| entry.id).collect::<Vec<_>>());
            self.render_entries(&entries);
            match self.results.error() {
                Some(error) => self.status.set_text(error),
                None if entries.is_empty() => self.status.set_text("No matching entries"),
                None => self.status.set_text(""),
            }
        }
    }

    fn render_entries(&mut self, entries: &[EntrySummary]) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.rows.clear();

        let mut current_section = None;
        for entry in entries {
            if current_section != Some(entry.pinned) {
                let section = if entry.pinned { "Pinned" } else { "Recent" };
                let label = gtk4::Label::new(Some(section));
                label.set_xalign(0.0);
                label.add_css_class("clipboard-section-title");
                let row = gtk4::ListBoxRow::new();
                row.set_selectable(false);
                row.set_activatable(false);
                row.set_child(Some(&label));
                self.list.append(&row);
                current_section = Some(entry.pinned);
            }

            let row = gtk4::ListBoxRow::new();
            row.set_widget_name(&entry.id.to_string());
            row.add_css_class("clipboard-entry");
            let content = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            let preview = gtk4::Label::new(Some(&entry.preview));
            preview.set_xalign(0.0);
            preview.set_wrap(true);
            preview.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
            let copied_at = gtk4::Label::new(Some(&format_relative_time(entry.copied_at)));
            copied_at.set_xalign(0.0);
            copied_at.add_css_class("clipboard-timestamp");
            content.append(&preview);
            content.append(&copied_at);
            row.set_child(Some(&content));
            self.list.append(&row);
            self.rows.insert(entry.id, row);
        }

        if let Some(id) = self.selection.selected_id()
            && let Some(row) = self.rows.get(&id)
        {
            self.list.select_row(Some(row));
        }
    }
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
    list.set_placeholder(Some(&gtk4::Label::new(Some("No clipboard history"))));
    let scroll = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .child(&list)
        .build();
    root.append(&scroll);

    let hints = gtk4::Label::new(Some("Esc Close"));
    hints.add_css_class("clipboard-hints");
    root.append(&hints);
    let status = gtk4::Label::new(Some("Connecting to daemon…"));
    status.set_xalign(0.0);
    status.add_css_class("clipboard-status");
    root.append(&status);
    window.set_child(Some(&root));

    let worker = runtime_socket_path()
        .ok()
        .and_then(|path| GuiWorker::spawn(path).ok());
    if worker.is_none() {
        status.set_text("Daemon unavailable");
    }
    let active_window_weak = Rc::downgrade(active_window);
    search.connect_search_changed(move |search| {
        if let Some(active_window) = active_window_weak.upgrade()
            && let Some(popup) = active_window.borrow_mut().as_mut()
        {
            popup.submit_query(search.text().to_string());
        }
    });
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

    PopupWindow {
        window,
        search,
        list,
        status,
        selection: SelectionModel::default(),
        results: SearchResults::default(),
        rows: HashMap::new(),
        worker,
    }
}

fn format_relative_time(copied_at: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64;
    let age_seconds = now.saturating_sub(copied_at).max(0) / 1_000;
    match age_seconds {
        0..=59 => "just now".to_owned(),
        60..=3_599 => format!("{}m ago", age_seconds / 60),
        3_600..=86_399 => format!("{}h ago", age_seconds / 3_600),
        _ => format!("{}d ago", age_seconds / 86_400),
    }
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
