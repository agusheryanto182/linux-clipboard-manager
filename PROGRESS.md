# Project Progress

## Current state

- Phase 0 environment, technical validation, and requested documentation are complete; the updated requirements and architecture are recorded in `GOALS.md`, `ARCHITECTURE.md`, and `docs/superpowers/specs/2026-12-14-linux-clipboard-manager-design.md`.
- The user approved the project direction and requested the documented refinements before Phase 1: headless daemon/minimal IPC in Phase 1; `Super+Shift+V` default when free; robust bounded X11 transfers; portable backup recovery and schedule catch-up; hard quotas independent of periodic cleaning; Xvfb when practical; preserve prototype evidence; check command-name collision.
- Phase 1 Tasks 1–3 are complete: the project has a version-1 bounded IPC contract, headless daemon lifecycle/status/stop commands, and a private XDG SQLite history store with migrations, persistence, deduplication, and pin state. X11 monitoring, search/quotas, and the GTK UI remain unimplemented.

## Phase 0 evidence

- Verified target: Debian 12, GNOME 43.9/X11, Rust/Cargo 1.94.1, GTK 4.8.3 development package, SQLite 3.40.1/FTS5 trigram, XFixes 5.0, libzstd 1.5.4, active user systemd session/Secret Service, and private runtime tmpfs.
- Synthetic probes passed for XFixes event, exact 128 KiB `INCR` transfer, visible GTK native window/search focus, FTS5 query, SQLite online backup and in-memory serialization, age encryption/wrong-identity rejection, and Zstandard round trip. GTK window-manager activation varied between runs and is not accepted as reliable yet.
- Probe source/commands/versions/limitations are preserved in `prototypes/phase0/` (not product code).
- GNOME currently binds Super+V/Super+M to the notification tray. Super+Shift+V is unassigned in inspected Shell/custom bindings. No shortcut/settings were changed. `/usr/bin/clipboard` is absent.

## Blockers and limitations

- `Xvfb`, `xvfb-run`, and `cargo-audit` are unavailable; do not install without approval. Use synthetic non-`CLIPBOARD` X11 atoms, protocol unit tests, and documented manual integration tests.
- `systemd-analyze verify` reports the package `ExecStart`/`ExecStop` binaries missing from `/usr/bin`, which is expected before installation; the user unit has not been installed/enabled. It also reports an unrelated legacy AnyDesk unit warning; do not modify that unit.
- External-application `INCR`, rapid ownership changes/source death, clipboard-manager coexistence, reliable GTK activation/shortcut invocation, prior-window focus restoration, actual keyring setup/recovery, systemd-managed login/logout/restart, and release resource usage remain unverified.
- One full test run exhausted the filesystem while debug/incremental artifacts accumulated. Only session-created `target/` directories were removed; the verified rerun used debug info/incremental compilation disabled and passed.
- GTK prints a non-fatal warning about an existing unknown `gtk-modules` setting; it was not modified.

## Task status

| Task | Status |
|---|---|
| Phase 0 environment and technical validation | Complete |
| Phase 0 requirements, architecture, plan, and evidence documentation | Complete |
| Phase 1 Task 1: Cargo foundation and versioned IPC protocol | Complete; all quality gates pass |
| Phase 1 Task 2: Headless daemon, secure local socket, and user service | Complete; all code quality gates pass |
| Phase 1 Task 3: XDG SQLite history and exact deduplication | Complete; all tests and quality gates pass |

## Next actions

1. Commit Phase 1 Task 3 with the SQLite/XDG implementation and tests.
2. Begin Phase 1 Task 4 with substring search, paging, and quotas independent of scheduled cleaning.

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