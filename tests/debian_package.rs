use std::fs;

#[test]
fn debian_control_has_runtime_dependencies_and_architecture() {
    let control = fs::read_to_string("packaging/debian/control").unwrap();

    assert!(control.contains("Package: linux-clipboard-manager"));
    assert!(control.contains("Architecture: any"));
    assert!(control.contains("${shlibs:Depends}"));
    assert!(control.contains("${misc:Depends}"));
}

#[test]
fn package_build_script_is_build_only_and_locked() {
    let script = fs::read_to_string("scripts/build-deb.sh").unwrap();

    assert!(script.contains("cargo build --locked --release"));
    assert!(script.contains("dpkg-shlibdeps"));
    assert!(script.contains("dpkg-deb --build"));
    assert!(!script.contains("systemctl --user enable"));
    assert!(!script.contains("dconf write"));
}

#[test]
fn package_layout_preserves_user_service_and_desktop_entry() {
    let rules = fs::read_to_string("packaging/debian/rules").unwrap();
    let unit = fs::read_to_string("packaging/systemd/clipboardd.service").unwrap();
    let desktop = fs::read_to_string("packaging/desktop/clipboard.desktop").unwrap();

    assert!(rules.contains("cargo build --locked --release"));
    assert!(unit.contains("ExecStart=/usr/bin/clipboardd"));
    assert!(desktop.contains("Exec=clipboard toggle"));
    assert!(desktop.contains("TryExec=clipboard"));
}

#[test]
fn package_has_no_data_purging_maintainer_scripts() {
    assert!(!std::path::Path::new("packaging/debian/postinst").exists());
    assert!(!std::path::Path::new("packaging/debian/prerm").exists());
    assert!(!std::path::Path::new("packaging/debian/postrm").exists());
}
