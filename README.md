# Linux Clipboard Manager

A planned, native Rust text clipboard manager for Debian 12/GNOME on X11. Phase 0 is complete; Phase 1 now has a versioned IPC protocol, headless daemon lifecycle, secure local socket, `clipboard status`/`clipboard daemon stop`, private XDG SQLite history with FTS5 substring search, paging, deduplication, pins, mandatory logical quotas, and a pure bounded transfer state machine. X11 monitoring, GTK UI, scheduled maintenance, backups, and packaging remain under development; there is not yet an installable clipboard-manager application.

## Target and design

- X11 `CLIPBOARD` monitoring via XFixes; no `PRIMARY` by default.
- GTK4/gtk4-rs search-first popup and Rust user daemon.
- SQLite history, bounded Unix-socket IPC, local age-encrypted/Zstandard backups.
- GNOME default shortcut proposal: `Super+Shift+V`; no desktop shortcut is changed automatically.
- Runtime is offline and rootless. Wayland support is deferred.

Read `GOALS.md` for the complete specification, `ARCHITECTURE.md` for verified technical decisions, `PLANS.md` for the current tasks, and `PROGRESS.md` for status.

## Phase 0 technology probe

The reproducible probe is not the application. It uses synthetic data and a unique X11 selection atom; it does not read or set the user's real `CLIPBOARD` or access keyring entries. On the recorded target machine, run:

```bash
cargo fmt --manifest-path prototypes/phase0/Cargo.toml -- --check
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 timeout 300s cargo run --manifest-path prototypes/phase0/Cargo.toml
```

It requires Rust 1.94+, GTK4 development files 4.8+, system SQLite with FTS5 trigram, X11/XFixes, and system Zstandard development files. The expected output and known limitations are in `prototypes/phase0/README.md`.

## Phase 1 custom-selection probe

`examples/x11_custom_selection_probe.rs` uses a separate synthetic selection, `_JUNIE_TEST_CLIPBOARD`, to verify inbound and restored 128 KiB `INCR` transfers between two X11 clients. It never uses `CLIPBOARD` or `PRIMARY`:

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 timeout 300s cargo run --locked --example x11_custom_selection_probe
```

This verifies protocol interoperability between the probe's two clients only; common desktop applications and clipboard managers still require manual testing.

## Installation and usage

Not available yet. No system package, user service, or GNOME shortcut is installed or enabled by the development workflow. Debian package and setup instructions will be added after their lifecycle tests pass.