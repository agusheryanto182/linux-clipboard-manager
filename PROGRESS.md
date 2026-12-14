# Project Progress

## Current state

- Phase 0 environment, technical validation, and requested documentation are complete; the updated requirements and architecture are recorded in `GOALS.md`, `ARCHITECTURE.md`, and `docs/superpowers/specs/2026-12-14-linux-clipboard-manager-design.md`.
- The user approved the project direction and requested the documented refinements before Phase 1: headless daemon/minimal IPC in Phase 1; `Super+Shift+V` default when free; robust bounded X11 transfers; portable backup recovery and schedule catch-up; hard quotas independent of periodic cleaning; Xvfb when practical; preserve prototype evidence; check command-name collision.
- Phase 1 Task 1 is complete: the root Cargo library defines the version-1 JSON IPC envelopes and bounded frame reader/writer. The daemon, socket server, CLI, GUI, and history store remain unimplemented.

## Phase 0 evidence

- Verified target: Debian 12, GNOME 43.9/X11, Rust/Cargo 1.94.1, GTK 4.8.3 development package, SQLite 3.40.1/FTS5 trigram, XFixes 5.0, libzstd 1.5.4, active user systemd session/Secret Service, and private runtime tmpfs.
- Synthetic probes passed for XFixes event, exact 128 KiB `INCR` transfer, visible GTK native window/search focus, FTS5 query, SQLite online backup and in-memory serialization, age encryption/wrong-identity rejection, and Zstandard round trip. GTK window-manager activation varied between runs and is not accepted as reliable yet.
- Probe source/commands/versions/limitations are preserved in `prototypes/phase0/` (not product code).
- GNOME currently binds Super+V/Super+M to the notification tray. Super+Shift+V is unassigned in inspected Shell/custom bindings. No shortcut/settings were changed. `/usr/bin/clipboard` is absent.

## Blockers and limitations

- `Xvfb`, `xvfb-run`, and `cargo-audit` are unavailable; do not install without approval. Use synthetic non-`CLIPBOARD` X11 atoms, protocol unit tests, and documented manual integration tests.
- External-application `INCR`, rapid ownership changes/source death, clipboard-manager coexistence, reliable GTK activation/shortcut invocation, prior-window focus restoration, actual keyring setup/recovery, systemd lifecycle, and release resource usage remain unverified.
- GTK prints a non-fatal warning about an existing unknown `gtk-modules` setting; it was not modified.

## Task status

| Task | Status |
|---|---|
| Phase 0 environment and technical validation | Complete |
| Phase 0 requirements, architecture, plan, and evidence documentation | Complete |
| Phase 1 Task 1: Cargo foundation and versioned IPC protocol | Complete; all quality gates pass |
| Phase 1 Task 2: Headless daemon, secure local socket, and user service | Not started |

## Next actions

1. Commit Phase 1 Task 1 with the focused protocol code/tests and verification results.
2. Begin Phase 1 Task 2 with test-first daemon/socket lifecycle and status IPC.

## Phase 1 Task 1 verification

- Test-first red: `cargo test --test ipc_protocol` failed on the missing protocol API; the bounded-output regression test also failed against an unbounded `serde_json::to_vec` implementation.
- Green: all 8 tests pass, including early rejection of oversized frames and bounded outgoing serialization.
- Quality gates: `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`, `cargo build --locked --release`, and `git diff --check` all exited successfully.