# Linux Clipboard Manager

A planned, native Rust text clipboard manager for Debian Linux, initially GNOME/X11. The active development host is Debian 13 Trixie/GNOME 48.7; Debian 12 Bookworm package compatibility remains unverified. Phase 1 provides the versioned IPC, headless daemon, private XDG SQLite history/search/quotas, and XFixes/Mio clipboard backend. Phase 2 provides the Catppuccin popup shell, bounded asynchronous paging/search, full-text preview, and restore/pin/delete/pause controls. Phase 3 provides private TOML settings, `clipboard config show/set`, live settings IPC, and a GTK settings panel; live GTK save/pause and restore-dialog click-through remain manual follow-ups; an automated, focus-guarded keyboard acceptance probe is available. Phase 4 provides cleaning/scheduling, encrypted backup/list/restore, portable JSON, and confirmed privacy deletion; automatic backup remains disabled. Synthetic probes use private selections/temporary XDG directories and never access the real clipboard; the package has not been installed.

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

## Phase 2 GTK toggle probe

Build the `clipboard` GTK executable, then run the temporary window/daemon lifecycle probe on the active GNOME/X11 session:

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --locked --bin clipboard
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 timeout 300s cargo run --locked --example gtk_daemon_toggle_probe
```

It uses temporary XDG directories and `_JUNIE_GUI_TEST_CLIPBOARD`, seeds pinned/recent/long-multiline synthetic entries, and leaves the popup open for eight seconds for manual focus, search, preview, pin/delete, and pause/resume inspection. If the popup is left open, a second toggle verifies close behavior; manually closing it early skips that toggle. It does not read or modify the real clipboard or desktop shortcuts.

## Phase 2 keyboard acceptance probe

With the session unlocked, run:

```bash
CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 cargo build --locked --bin clipboard --example gtk_keyboard_acceptance_probe
timeout 90s target/debug/examples/gtk_keyboard_acceptance_probe
```

It seeds three synthetic entries in temporary XDG directories, opens the popup three times, and injects XTEST key presses (Down/Up/Enter, typed search, Escape). Restores go to the private `_JUNIE_KEYBOARD_TEST_CLIPBOARD` selection, which the probe reads back. Before every key it checks that `_NET_ACTIVE_WINDOW` is the popup owned by its own child process and aborts otherwise, so a locked screen or a focus-stealing refusal fails safely without sending keystrokes elsewhere. Do not type while it runs.

## Phase 2 synthetic search benchmark

To measure the warm FTS5 page query using 10,000 synthetic entries and an isolated temporary database:

```bash
CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_INCREMENTAL=0 cargo run --locked --release --example search_10k_benchmark
```

One target-machine run returned 20 results in 10,877 µs. This is one synthetic measurement, not a performance guarantee.

## Phase 3 settings dialog probe

To inspect the native settings panel with synthetic defaults (no daemon, config file, or clipboard is used):

```bash
probe_config="$(mktemp -d)"
trap 'rm -rf -- "$probe_config"' EXIT
XDG_CONFIG_HOME="$probe_config" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 timeout 20s cargo run --locked --example gtk_settings_dialog_probe
```

The probe displays the settings panel and restore dialog briefly with synthetic defaults/a backup row, verifies form validation, and keeps saving/restoration disabled; no daemon is started.

## Phase 4 manual maintenance

`clipboard clean`, `clipboard clean --dry-run`, and `clipboard storage` report/remove expired or over-limit unpinned entries without printing clipboard text. The persisted scheduler performs startup catch-up and daily cleaning when enabled; mandatory per-capture quotas remain active when it is off. Manual encrypted backup/list/restore is available, while unattended backup remains disabled until recovery-key setup is complete.

## Phase 4 manual encrypted backup

After the package is installed, `clipboard backup setup` explicitly creates an app-specific age identity in Secret Service, then `clipboard backup` writes an encrypted snapshot of history and TOML settings to the configured backup directory. `clipboard backup list` shows metadata only; verified new files rotate older app-owned backups according to the 3-file/150 MiB defaults while preserving the newest backup. If Secret Service is unavailable, `clipboard backup create --passphrase` prompts without echo and uses age scrypt; automatic backup remains disabled until secure recovery export is configured. Restore requires explicit confirmation with `clipboard restore backup-<timestamp>.age --yes` and can use `--passphrase`; it creates a recovery snapshot before replacing data. A GTK backup-list/restore dialog is implemented, but its live click-through still needs manual verification. Keyring setup was not exercised in tests.

## Phase 4 portable history and privacy deletion

`clipboard import PATH` validates bounded versioned JSON, deduplicates entries, and respects current limits. `clipboard export PATH --yes` writes plaintext JSON with mode `0600`; the CLI warns before writing, and the export contains sensitive clipboard text. `clipboard clear` removes unpinned history; `clipboard clear --all --yes` pauses recording and deletes history plus app-owned backups, but preserves configuration and unrelated files.

## Phase 5 performance measurements

The release probe and single-run host results are documented in [`docs/performance.md`](docs/performance.md). It uses 10,000 synthetic entries, private XDG roots, and a private X11 selection; popup open measured 125–160 ms on the Trixie host (one 308 ms first launch after a rebuild), within the 200 ms target.

## Installation and usage

The build-only Debian recipe is `scripts/build-deb.sh`; on the verified Trixie host it writes a `.deb` under ignored `target/debian-packages/`. The package has not been installed or lifecycle-tested, Bookworm compatibility is unverified, and the maintainer address remains an `example.invalid` placeholder that must be replaced before publishing. The development workflow does not install the package, enable the user service, change GNOME settings, or register a shortcut; see `docs/desktop-integration.md` for manual steps.