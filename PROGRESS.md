# Project Progress

## Current state

- Phase 0 environment, technical validation, and requested documentation are complete; the updated requirements and architecture are recorded in `GOALS.md`, `ARCHITECTURE.md`, and `docs/superpowers/specs/2026-12-14-linux-clipboard-manager-design.md`.
- The user approved the project direction and requested the documented refinements before Phase 1: headless daemon/minimal IPC in Phase 1; `Super+Shift+V` default when free; robust bounded X11 transfers; portable backup recovery and schedule catch-up; hard quotas independent of periodic cleaning; Xvfb when practical; preserve prototype evidence; check command-name collision.
- Phase 1 Tasks 1–7, Phase 2 Tasks 8–10, Phase 3 Tasks 11–14, Phase 4 Tasks 15–20, and Phase 5 Tasks 21–23 are implemented. Phase 5 Task 24 final verification is done. A Trixie-targeted `.deb` recipe builds and inspects; it has not been installed. Bookworm compatibility remains unverified, and no service or shortcut was enabled.

## Phase 0 evidence

- Rechecked development host: Debian 13 Trixie, GNOME 48.7/X11, kernel `6.12.121+deb13-amd64`, Rust/Cargo 1.94.1, GTK 4.18.6, SQLite 3.46.1/FTS5, XFixes 5.0, libzstd 1.5.7, active user systemd session/Secret Service, and private runtime tmpfs. Debian 12 Bookworm package compatibility is not verified.
- Synthetic probes passed for XFixes event, exact 128 KiB `INCR` transfer, visible GTK native window/search focus, FTS5 query, SQLite online backup and in-memory serialization, age encryption/wrong-identity rejection, and Zstandard round trip. GTK window-manager activation varied between runs and is not accepted as reliable yet.
- Probe source/commands/versions/limitations are preserved in `prototypes/phase0/` (not product code).
- GNOME currently binds Super+V/Super+M to the notification tray. Super+Shift+V is unassigned in inspected Shell/custom bindings. No shortcut/settings were changed. `/usr/bin/clipboard` is absent.

## Blockers and limitations

- `Xvfb`, `xvfb-run`, and `cargo-audit` are unavailable; do not install without approval. Use synthetic non-`CLIPBOARD` X11 atoms, protocol unit tests, and documented manual integration tests.
- `systemd-analyze verify` reports the package `ExecStart`/`ExecStop` binaries missing from `/usr/bin`, which is expected before installation; the user unit has not been installed/enabled. It also reports an unrelated legacy AnyDesk unit warning; do not modify that unit.
- Real application/clipboard-manager interoperability, injected GNOME keyboard flow/focus restoration, actual keyring setup/recovery, systemd-managed login/logout/restart, and release resource usage remain unverified. `xdotool` is unavailable and was not installed; synthetic external-client inbound/outbound `INCR` passed on non-`CLIPBOARD` selections.
- One full test run exhausted the filesystem while debug/incremental artifacts accumulated. Only session-created `target/` directories were removed; the verified rerun used debug info/incremental compilation disabled and passed.
- GTK prints a non-fatal warning about an existing unknown `gtk-modules` setting; it was not modified.

## Task status

| Task | Status |
|---|---|
| Phase 0 environment and technical validation | Complete |
| Phase 0 requirements, architecture, plan, and evidence documentation | Complete |
| Phase 1 Task 1: Cargo foundation and versioned IPC protocol | Complete; all quality gates pass |
| Phase 1 Task 2: Headless daemon, secure local socket, and user service | Complete; all code quality gates pass |
| Phase 1 Task 3: XDG SQLite history and exact deduplication | Complete |
| Phase 1 Task 4: Search, paging, and mandatory quota enforcement | Complete; all tests and quality gates pass |
| Phase 1 Task 5: Bounded clipboard transfer state machine | Complete; all tests and quality gates pass |
| Phase 1 Task 6: X11 clipboard ownership and Mio event integration | Complete; committed as `26f8756` |
| Phase 1 Task 7: Daemon, history worker, and clipboard integration | Complete; all tests and custom-selection example pass |
| Phase 2 Task 8: GTK application shell and floating popup | Complete; all tests, toggle probe, and quality gates pass |
| Phase 2 Task 9: Bounded asynchronous history/search model | Complete; tests, benchmark, and release build pass |
| Phase 2 Task 10: Keyboard actions, previews, and privacy controls | Implemented; automated tests and release build pass; desktop keyboard validation pending |
| Phase 3 Task 11: Validated XDG settings store | Complete; all settings tests and quality gates pass |
| Phase 3 Task 12: Live settings IPC and CLI | Complete; tests and quality gates pass |
| Phase 3 Task 13: GTK settings and privacy controls | Implemented; automated tests and dialog smoke pass; live GTK save/pause verification pending |
| Phase 3 Task 14: Manual desktop/startup integration artifacts | Complete; metadata tests pass; no service or shortcut enabled |
| Phase 4 Task 15: Cleaning engine and storage reporting | Complete; all tests, Clippy, release build, and link checks pass |
| Phase 4 Task 16: Nonblocking automatic maintenance scheduler | Complete; all tests, Clippy, release build, and daemon probe pass |
| Phase 4 Task 17: Compressed authenticated backup creation | Complete; all tests, Clippy, release build, and dependency checks pass |
| Phase 4 Task 18: Backup listing and verified rotation | Complete; all tests, Clippy, release build, and daemon link checks pass |
| Phase 4 Task 19: Confirmed backup restore and recovery snapshot | Complete; all tests, Clippy, release build, and daemon link checks pass |
| Phase 4 Task 20: Portable JSON and confirmed privacy deletion | Complete; all tests, Clippy, release build, and probe checks pass |
| Phase 5 Task 21: Dependency/security inventory | Complete; inventory test, all Rust gates, release/link checks, and desktop validation pass |
| Phase 5 Task 22: Release resource and performance measurements | Complete; release probe, metrics, and quality checks pass; popup target miss recorded |
| Phase 5 Task 23: Build-only Debian packaging | Complete; Trixie `.deb` builds and payload is inspected; package remains uninstalled |
| Phase 5 Task 24: Final verification and handoff | Complete; all gates and safe probes pass; popup target met on Trixie; backup scrypt cost pinned; owner-run desktop/install checks listed in `PLANS.md` |

## Next actions

1. Owner-run checks listed under Task 24 in `PLANS.md`: unlocked-session keyboard probe, `.deb` install/upgrade/remove/purge, user-unit login lifecycle, manual `Super+Shift+V`, settings/restore click-through, real Secret Service backup setup, maintainer field, Bookworm build.
2. Daily-use readiness is not claimed until those pass.

## Phase 1 Task 1 verification

- Test-first red: `cargo test --test ipc_protocol` failed on the missing protocol API; the bounded-output regression test also failed against an unbounded `serde_json::to_vec` implementation.
- Green: all 8 tests pass, including early rejection of oversized frames and bounded outgoing serialization.
- Quality gates: `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`, `cargo build --locked --release`, and `git diff --check` all exited successfully.

## Phase 1 Task 2 verification

- Nine isolated socket tests and one subprocess lifecycle test pass: restrictive permissions, status IPC, active-instance protection, stale restart, symlink/insecure/non-socket path rejection, graceful shutdown, and socket cleanup.
- Full quality gates pass: formatting check, Clippy with `-D warnings`, all 18 tests, locked release build, and `git diff --check`.
- `systemd-analyze verify` cannot pass before package installation because `/usr/bin/clipboardd` and `/usr/bin/clipboard` do not yet exist; no service was installed or enabled.

## Phase 1 Task 3 verification

- 18 history/XDG integration tests and the digest-collision unit test pass, covering SQLite 3.40.1 WAL, schema version, exact Unicode/multiline persistence, stable IDs, pin/dedup/delete behavior, symlink/mode checks, and 256 KiB boundaries.
- Full suite: 37 tests pass. `cargo fmt --all -- --check`, Clippy with `-D warnings`, and locked release build pass with debug/incremental output reduced after the disk-capacity failure.
- Test-first deviation: no pre-implementation red run was performed for Task 3; its focused tests were first executed after the implementation. This is recorded rather than claimed as red/green. Run focused tests red before implementation for every remaining behavior task.

## Phase 1 Task 4 verification

- 14 isolated search/quota tests pass, covering the v1→v2 FTS migration, clock-rollback recency, substring/Unicode/short queries, literal-safe search, bounded pages/previews, cleaning-disabled count/byte enforcement, pin protection, and logical/physical usage reporting.
- Full suite: 51 tests pass. Formatting, Clippy with `-D warnings`, and locked release build pass using the documented low-disk build settings.
- Test-first deviation: no pre-implementation red run was performed for Task 4; focused tests first ran after implementation. This is recorded explicitly; Task 5 must run its state-machine tests red before implementation.
- Task 3 has commit `2ae3d89`; Task 4 has its own focused commit `f7ca6d6`.

## Phase 1 Task 5 verification

- All 13 transfer-state tests pass: size boundaries, exact-limit byte round trip, idle/hard timeouts, type/format and UTF-8 validation, source-owner cancellation, generation ordering, eight-generation cap, rapid changes, and recovery after malformed transfers.
- The full 64-test suite, formatting, Clippy, release build, and diff checks pass.
- Test-first deviation: no pre-implementation red run was performed for Task 5; tests were first executed after implementation. This is recorded rather than claimed as red/green.

## Phase 1 Task 6 verification

- The headless Mio waker test passes, and `examples/x11_custom_selection_probe.rs` passes 128 KiB inbound capture and outbound restore through `INCR` between separate X11 clients on `_JUNIE_TEST_CLIPBOARD`.
- The full 65-test suite, formatting, Clippy, locked release build, and diff checks pass. No real `CLIPBOARD`/`PRIMARY` selection, user shortcut, or service was used.
- Test-first deviation: the Mio waker test was first executed after implementation; no red run was performed. Task 7 integration tests must run red before wiring components.

## Phase 1 Task 7 verification

- Four isolated daemon/IPC integration tests pass: capture persistence/search, restore command routing without a feedback row, status, and history persistence across worker restart. The worker bounded-queue test also passes.
- `examples/daemon_custom_selection_probe.rs` passes end to end using temporary XDG directories and `_JUNIE_DAEMON_TEST_CLIPBOARD`; it verifies capture, IPC search, restore, and no loop, without touching `CLIPBOARD` or `PRIMARY`.
- The full 71-test suite, formatting, Clippy, locked release build, and diff checks pass.
- Test-first deviation: Task 7 tests were first executed after the APIs were wired. This is recorded explicitly; future behavior work must run focused tests red before implementation.

## Phase 2 Task 8 verification

- The CLI toggle parser and four `SelectionModel` tests pass. The GTK daemon-toggle probe passed on GNOME/X11: popup opens, the second invocation closes it, and the synthetic daemon remains responsive.
- The full suite passes 76 tests; formatting, Clippy, and release build pass. Release `clipboardd` links SQLite/libc without GTK; the `clipboard` UI links GTK4.
- GTK window activation/focus and custom-keybinding behavior remain compositor-dependent; no global shortcut or desktop setting was changed.

## Phase 2 Task 9 verification

- All 6 GUI worker tests pass, covering the latest-query mailbox, stale generations, page/search request selection, bounds, and a real isolated Unix-socket query.
- Warm release FTS5 search: 20 paged results from 10,000 synthetic rows in 10,877 µs on this run (under the 50 ms target; one synthetic measurement, not a guarantee).
- The GTK toggle probe starts with synthetic pinned/recent entries and leaves the daemon running; visual result rendering is available for manual review during its display window.
- Test-first deviation: no pre-implementation red run was performed for Task 9; focused worker tests were first executed after implementation. This is recorded rather than claimed as red/green.

## Phase 2 Task 10 verification

- Controller/worker tests cover Enter/restore, Escape/close, pin/delete confirmation and selected-ID stability, paused-state control availability, action dispatch, full-text preview response, bounded action queue, and sequential page append/stale-page rejection.
- All 94 tests, formatting, Clippy, and release build pass. The synthetic toggle probe opens seeded pinned/recent/long-text history and confirms daemon independence.
- Desktop key injection and manual keyboard/focus-restoration acceptance remain unverified because `xdotool` is unavailable; no package was installed and no real clipboard was accessed.
- Test-first deviation: most Task 10 action/paging tests first ran after implementation; this is recorded rather than presented as red/green.

## Phase 3 Task 11 verification

- 14 settings tests pass for defaults, validation, XDG fallback, private directory/file modes, atomic persistence, unknown/corrupt config, and symlink protection.
- The full 108-test suite, formatting, Clippy, locked release build, and diff checks pass. Release `clipboardd` links SQLite/libc without GTK; GTK remains isolated to `clipboard`.
- No settings were written under the real user's XDG directories, no service was enabled, and no desktop shortcut was changed.
- Test-first red: `cargo test --locked --test settings` failed before `SettingsStore`/`AppSettings` existed; the settings-specific suite now passes.

## Phase 3 Task 12 verification

- Nine settings IPC/CLI tests pass for defaults, updates across restart, invalid values, live history limits, pinned-capacity conflict, secure-backup rejection, recording pause/resume, config display, and config update.
- The full 117-test suite, formatting, Clippy, locked release build, and diff checks pass. The daemon remains GTK-free; process tests use private config/data/runtime directories and `_JUNIE_TEST_CLIPBOARD`.
- Test-first deviation: no pre-implementation red run was performed for Task 12; focused settings IPC tests first ran after service wiring. This is recorded rather than claimed as red/green.
- Automatic startup/backup preferences are persisted only; the user service, GNOME shortcut, and automatic backup are not enabled.

## Phase 3 Task 13 verification

- The 124-test suite, formatting, Clippy, release build, and GTK-free daemon link check pass. Synthetic probes pass daemon capture/restore, GTK toggle with temporary seeded history, and settings-dialog construction with defaults.
- `WM_CLASS` exclusions are best-effort when the owner exposes metadata; sensitive-hint and unattended-backup controls remain disabled on this X11/no-keyring path.
- Real keyboard injection, focus restoration, and submitting the GTK settings dialog against the running daemon were not manually exercised; `xdotool` is unavailable and was not installed. No real clipboard or desktop setting was touched.
- Phase 3 Tasks 12–13 share `AppSettings`, settings IPC, and the GTK action worker and will be included in one focused commit; no separate Task 12 commit was made.

## Phase 3 Task 14 verification

- All 3 desktop metadata/manual-guide tests pass. The desktop entry invokes `clipboard toggle`; the user service retains a private runtime directory and user-only umask.
- `systemd-analyze verify` reports missing `/usr/bin/clipboardd` and `/usr/bin/clipboard` because no package is installed, plus the unrelated AnyDesk PIDFile warning. No service was enabled and no desktop setting was changed.
- Test-first deviation: metadata tests were first run after writing the files; this is recorded rather than claimed as red/green.

## Phase 4 Task 15 verification

- Six history-cleaning tests and two maintenance IPC/CLI tests pass for expiration, dry-run, count/byte eviction, pin preservation, storage reporting, and content-free output.
- Full quality gates pass: 148 tests, formatting, Clippy, release build, `ldd` confirms `clipboardd` has no GTK link, and `git diff --check` is clean.
- The cleaner reports logical history separately from database/WAL/SHM bytes and uses only synthetic temporary databases; it does not VACUUM after every capture.
- Test-first deviation: maintenance tests were first executed after implementation; this is recorded rather than claimed as red/green.

## Phase 4 Task 16 verification

- Seven scheduler tests pass, including deterministic catch-up decisions, persisted last-run state, disabled-mode quota enforcement, live enablement, and shutdown.
- `daemon_custom_selection_probe` passes end-to-end with automatic startup cleaning enabled, using private config/data/runtime directories and `_JUNIE_DAEMON_TEST_CLIPBOARD`.
- The full 171-test suite, formatting, Clippy, locked release build, `git diff --check`, and daemon/UI link inspection pass; `clipboardd` remains GTK-free.
- Task 16 tests first ran red because the scheduler module/API were absent; the implementation now passes the focused test target.

## Phase 4 Task 17 verification

- 11 codec/store tests and one private-socket backup test pass for WAL snapshot, encrypted DB+TOML round-trip, PQ/scrypt authentication, passphrase redaction, mode `0600`, and IPC responsiveness during encryption.
- The full 186-test suite, formatting, Clippy, release build, and link checks pass; targeted release backup creation/IPC tests pass. No Tokio runtime is in the dependency graph.
- Automatic backup is still disabled; Secret Service identity creation was not exercised, and no existing keyring entry was read or modified. `cargo-audit` is unavailable and remains for Phase 5.
- Test-first deviation: no pre-implementation red run was performed for Task 17; focused tests first ran after implementation. This is recorded rather than claimed as red/green.

## Phase 4 Task 18 verification

- Five synthetic rotation tests pass for metadata-only listing, count/budget boundaries, newest-backup preservation, and never removing unrelated files.
- The passphrase backup IPC integration test passes with responsive status/list requests and confirms no synthetic clipboard text appears in output.
- Test-first deviation: rotation tests were first run after implementation; this is recorded rather than claimed as red/green.
- Full suite: 186 tests, format, Clippy, release build, and daemon/UI link check pass. `clipboardd` remains GTK-free.

## Phase 4 Task 19 verification

- Seven synthetic restore tests and the private-daemon restore-job test pass for valid restore/config, recovery snapshot, wrong credential, corruption, incompatible schema, unsafe paths, injected transactional failure, pause/resume, and shared settings reload.
- The GTK backup list/restore dialog is constructed with synthetic backup metadata and explicit confirmation; live click-through remains unverified because no safe key-injection tool is available.
- Test-first red: restore tests initially failed because restore APIs were absent; transaction and credential failure paths now pass.
- The full 208-test suite, formatting, Clippy, release build, `git diff --check`, and daemon/UI link checks pass. The dependency graph contains no Tokio runtime.

## Phase 4 Task 20 verification

- Seven portable-data tests and two daemon IPC tests pass for Unicode round-trip, import dedupe/limits, malformed/oversized input, `0600` export files, confirmation, and app-owned backup deletion.
- Exported JSON content is printed only to the explicitly selected plaintext file; CLI/IPC output contains counts/metadata, not clipboard text. History/settings/backups use private temporary fixtures.
- Test-first red: the initial portable target failed because `PortableHistory`/store APIs were absent; IPC tests were added after the service APIs existed.
- The final 190-test all-target inventory, formatting, Clippy, release build, and `ldd` checks pass; `clipboardd` remains GTK-free. The synthetic daemon and GTK popup/settings probes pass on this X11 host with private XDG paths.

## Phase 5 Task 21 verification

- The lockfile-driven direct-dependency inventory test passes; `cargo tree --depth 1` lists all direct dependencies and `cargo tree -i tokio` confirms no Tokio package.
- `ldd` shows `clipboardd` links SQLite/Zstandard without GTK; `clipboard` links GTK4 and desktop libraries. `cargo-audit` is unavailable and was not run; no advisory scan is claimed.
- `desktop-file-validate` passes after removing a duplicate main category. `systemd-analyze verify` still reports only absent installed `/usr/bin` binaries plus the pre-existing AnyDesk `/var/run` warning.
- Test-first deviation: the inventory document was drafted before its coverage test was run; this is recorded rather than claimed as red/green.

## Phase 5 Task 24 verification

- `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked` (191 passed, 0 failed), `cargo build --locked --release`, `cargo build --no-default-features --bin clipboardd`, and `git diff --check` pass. `ldd target/release/clipboardd` has no GTK/GDK libraries.
- Safe probes pass: `x11_custom_selection_probe` (128 KiB INCR in/out), `daemon_custom_selection_probe`, `search_10k_benchmark` (20 results in 11.3 ms), `gtk_settings_dialog_probe`, and `gtk_daemon_toggle_probe`.
- `scripts/build-deb.sh` rebuilt the `.deb`; `desktop-file-validate` passes; `systemd-analyze --user verify` reports only the not-yet-installed `/usr/bin` binaries. Not installed.
- Release probe re-run on Trixie: popup map 125–160 ms over eight runs (one 308 ms first launch after rebuild), daemon idle 7.1 MiB RSS, 0% CPU. The old 313/308 ms figures were from the Debian 12/GTK 4.8 host.
- Bug found and fixed test-first: passphrase backups let age calibrate scrypt each run, giving N = 2^15–2^20 (32 MiB–1 GiB peak, 2.96 s worst run). `passphrase_backups_use_fixed_bounded_scrypt_work_factor` failed (`15` vs `18`) before the fix and passes after; backup now peaks at 274 MiB in 916 ms. Restore caps N at 2^20. `scrypt`/`salsa20` are optimized in dev builds so backup tests keep release-like timing (the 30 s restore-job test timed out at N = 2^18 unoptimized); no test timeout was loosened.
- New `gtk_keyboard_acceptance_probe` (XTEST, focus-guarded) aborted without injecting any key because the GNOME screen was locked (`_NET_ACTIVE_WINDOW` = 0). Keyboard flow remains unverified on the live desktop.

## Phase 5 Task 23 verification

- The package contract tests pass, `scripts/build-deb.sh` creates a `.deb`, and `dpkg-deb --field/--contents` confirms both binaries, desktop entry, user unit, and docs are included.
- The package is Trixie-specific on the current host (`libglib2.0-0t64`, `libzstd1 >=1.5.5`); no Bookworm compatibility claim is made. `dpkg-shlibdeps` emits expected usr-merge/binary-staging warnings; no package was installed.
- `desktop-file-validate` passes. `systemd-analyze verify` reports missing package-installed `/usr/bin` binaries plus the unrelated AnyDesk PIDFile warning; the unit was not installed or enabled.
- The Trixie `.deb` contains `clipboard`, `clipboardd`, the desktop entry, user unit, and docs with non-group-writable file modes. `dpkg-shlibdeps` emits nonfatal usr-merge and staging-path warnings; generated `Depends` were inspected.
- The maintainer field remains an explicit placeholder; replace it before publishing. No package install, service enablement, or system configuration change was performed.

## Phase 5 Task 22 verification

- Release probe measured daemon idle RSS/PSS 7,064/4,122 KiB and 0% CPU; 10k search returned one match in 21 ms; clean took 62 ms; passphrase backup took 1,074 ms with 278,053 KiB peak PSS.
- Cold/warm popup map took 313/308 ms, above the 200 ms target; GTK process RSS/PSS was about 152/106 MiB. These are single-run results, not guarantees; no packet-level network measurement was performed.
- `cargo test --locked --example release_resource_probe`, full 222-test suite, format, Clippy, release build, and diff checks pass. No real clipboard or desktop settings were touched.
- The full 205-test suite, formatting, Clippy, release build, and diff checks pass.
