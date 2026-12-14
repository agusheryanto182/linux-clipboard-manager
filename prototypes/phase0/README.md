# Phase 0 Technology Probe

This disposable-size Rust program preserves the evidence gathered on 2026-12-14. It is not application code. It uses synthetic strings and the unique `_JUNIE_PHASE0_SYNTHETIC_SELECTION` atom; it never accesses or changes the X11 `CLIPBOARD` or `PRIMARY` selection, and it does not read or write keyring entries or desktop settings.

## Environment and dependencies

Validated on Debian 12, GNOME 43.9/X11, Rust/Cargo 1.94.1, GTK 4.8.3 (`libgtk-4-dev`), system SQLite 3.40.1 with FTS5 trigram, XFixes 5.0, and system `libzstd` 1.5.4. Direct dependencies are pinned in `Cargo.toml` (`age` 0.12.1, gtk4 0.11.5, rusqlite 0.39.0, x11rb 0.14.0, zstd 0.14.5); `Cargo.lock` records transitive versions.

`rusqlite` 0.39.0 is selected because it builds on stable Rust 1.94.1 with system SQLite 3.40.1. The 0.40.x line pulls `libsqlite3-sys` using unstable `cfg_select`; 0.44.0 requires SQLite 3.45.3 or newer.

Required commands:

```bash
cargo fmt --manifest-path prototypes/phase0/Cargo.toml -- --check
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 timeout 300s cargo run --manifest-path prototypes/phase0/Cargo.toml
```

Cargo downloads Rust crates when not cached; the application itself makes no network requests. The GTK check presents an undecorated test window for about half a second and focuses its synthetic search field. GTK may print a non-fatal warning about the existing unrecognized `gtk-modules` key in the user's GTK settings; the probe does not modify that file.

## What it checks

- SQLite FTS5 trigram substring query for `eedle` inside synthetic `needles`; SQLite online backup into memory and serialization.
- `age` encryption/decryption of synthetic bytes and rejection of a wrong identity; Zstandard compression/decompression.
- Registered GTK4 application/window presentation and search-field focus; window-manager active state is printed as diagnostic because it varied between runs.
- XFixes selection-owner notification on a private custom selection; a 128 KiB synthetic `INCR` transfer in 16 KiB chunks and exact receiver comparison.

Expected pass lines:

```text
PASS: system SQLite 3.40.1 supports FTS5 trigram substring search, online backup, and in-memory serialization.
PASS: age authenticated encryption and system Zstandard round-tripped synthetic data.
GTK probe: visible=true, search_focused=true, focused_widget=GtkText
GTK window-manager active state: <may vary by activation policy>
XFixes server version: 5.0
PASS: x11rb received an XFixes selection-owner notification for a synthetic, non-CLIPBOARD selection.
PASS: synthetic X11 selection ownership and 128 KiB INCR transfer round-tripped exactly.
```

## Limitations

- The INCR owner and requestor are the same X11 client; no external clipboard application's `INCR` implementation was tested.
- The window-manager `is_active` result varied between runs (`true` and `false`); reliable activation from a GNOME custom shortcut is not proven. This does not test the actual `CLIPBOARD`, GTK window positioning, prior-window focus restoration, global shortcuts, systemd lifecycle, keyring CRUD, database sizing, streaming backups, or resource usage.
- `Xvfb`/`xvfb-run` and `cargo-audit` are unavailable on the target. No system package was installed. Do not run clipboard tools that target the real selection as part of this probe.
- The probe uses a short process-level timeout in the documented command; the product must additionally implement its own bounded transfer timers and cancellation.