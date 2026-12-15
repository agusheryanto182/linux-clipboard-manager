use std::fs;

#[test]
fn desktop_entry_invokes_popup_without_terminal() {
    let desktop = fs::read_to_string("packaging/desktop/clipboard.desktop").unwrap();

    assert!(desktop.contains("Exec=clipboard toggle"));
    assert!(desktop.contains("TryExec=clipboard"));
    assert!(desktop.contains("Terminal=false"));
    assert!(desktop.contains("NoDisplay=true"));
}

#[test]
fn user_service_runs_after_graphical_session_with_private_runtime() {
    let service = fs::read_to_string("packaging/systemd/clipboardd.service").unwrap();

    assert!(service.contains("After=graphical-session.target"));
    assert!(service.contains("PartOf=graphical-session.target"));
    assert!(service.contains("ExecStart=/usr/bin/clipboardd"));
    assert!(service.contains("ExecStop=/usr/bin/clipboard daemon stop"));
    assert!(service.contains("RuntimeDirectory=clipboard"));
    assert!(service.contains("RuntimeDirectoryMode=0700"));
    assert!(service.contains("UMask=0077"));
    assert!(!service.contains("User=root"));
}

#[test]
fn manual_desktop_guide_does_not_change_shortcuts_or_enable_service() {
    let guide = fs::read_to_string("docs/desktop-integration.md").unwrap();

    assert!(guide.contains("Super+Shift+V"));
    assert!(guide.contains("dconf"));
    assert!(guide.contains("systemctl --user enable"));
    assert!(guide.contains("clipboard toggle"));
}
