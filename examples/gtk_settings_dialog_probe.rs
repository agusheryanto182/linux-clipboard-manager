use std::error::Error;
use std::time::Duration;

use gtk4::prelude::*;
use linux_clipboard_manager::config::settings::AppSettings;

#[path = "../src/gui/settings_dialog.rs"]
mod settings_dialog;

fn main() -> Result<(), Box<dyn Error>> {
    let application = gtk4::Application::builder()
        .application_id("io.github.agusheryanto182.LinuxClipboardSettingsProbe")
        .build();
    application.connect_activate(|application| {
        let parent = gtk4::ApplicationWindow::builder()
            .application(application)
            .title("Settings probe parent")
            .default_width(1)
            .default_height(1)
            .build();
        let dialog = settings_dialog::SettingsDialog::new(application, &parent);
        dialog.load(&AppSettings::default());
        dialog.set_status("Synthetic settings preview; saving is disabled.");
        dialog.set_save_enabled(false);
        assert_eq!(dialog.to_settings().unwrap(), AppSettings::default());
        dialog.window.present();

        let application = application.clone();
        gtk4::glib::timeout_add_local_once(Duration::from_secs(8), move || {
            application.quit();
        });
    });
    let _ = application.run_with_args(&["clipboard-settings-probe"]);
    println!("PASS: GTK settings dialog opened with synthetic defaults; no settings were saved.");
    Ok(())
}

// This preview never writes settings or touches the clipboard.
