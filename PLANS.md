# Phase 1 Core Foundation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Deliver Phase 1’s independently testable foundation: a headless user daemon, versioned/bounded Unix IPC, persistent SQLite history, mandatory quotas, and the GNOME/X11 clipboard backend.

**Architecture:** One Cargo package with a shared library, GTK-free `clipboardd`, and a `clipboard` CLI/UI binary. A bounded Unix socket establishes the daemon interface before GUI work; one X11 event owner handles clipboard operations and forwards completed synthetic-safe text events to the history worker.

**Tech Stack:** Rust 1.94.1/edition 2024; `x11rb`+XFixes; `mio` 1.2.6 poller; system SQLite 3.40.1/`rusqlite`; `serde_json` length-framed IPC; standard-library Unix sockets/channels; systemd user unit. Add dependencies only after license/MSRV/maintenance review.

**Spec:** `GOALS.md`; decisions/evidence in `ARCHITECTURE.md` and `docs/superpowers/specs/2026-12-14-linux-clipboard-manager-design.md`.

## Global Constraints

- First acceptance target is Debian 12, GNOME 43 on X11; do not implement Wayland in the initial release.
- Monitor `CLIPBOARD` only; do not monitor `PRIMARY`; use XFixes events, not aggressive polling.
- Text-only, preserve full Unicode/multiline text; reject empty, unsupported, or oversized entries; maximum item size is 256 KiB.
- Defaults: 10,000 entries, 50 MiB logical UTF-8 history-byte quota, 50 MiB measured physical target, 30-day unpinned retention; mandatory per-capture count/logical-byte enforcement stays active when optional periodic cleaning is disabled.
- Pinned items survive ordinary expiration/eviction but must not silently exceed the logical quota; report and reject a new capture if pinned content blocks capacity. Report physical SQLite/WAL/SHM growth separately.
- X11 transfer limits: 256 KiB, 8 active transfers, 16 KiB chunks, 5-second inactivity timeout, 30-second hard deadline; reject stale, malformed, incomplete, or superseded data.
- Default GNOME shortcut is `Super+Shift+V` on the inspected session; do not change desktop shortcuts/settings without explicit approval.
- IPC uses version 1, 4-byte big-endian length prefix, 2 MiB maximum frame, and at most four concurrent clients; use `$XDG_RUNTIME_DIR`, socket `0600`, directory `0700`, no `/tmp` fallback.
- Rootless and offline at runtime; no real clipboard data in tests/logs, no keyring secrets in tests/config/logs, no root service, no large async runtime, no custom crypto.
- Do not install system packages, enable services, or change dconf without explicit approval. Current host lacks Xvfb and cargo-audit; do not install them.

## Review Focus

1. Malformed/truncated or oversized socket frames must be rejected before unbounded allocation (Task 1 protocol tests).
2. Active, stale, symlink, or wrong-permission socket paths must never make the daemon unlink another live endpoint or expose the IPC socket (Task 2 lifecycle/permission tests).
3. Unicode/multiline text, duplicate digest collisions, and re-copying pinned items must preserve exact text and pin state (Task 3 history tests).
4. Pinned content at capacity and optional cleaning disabled must still enforce count/logical-byte quotas without deleting pins; report physical database growth separately (Task 4 quota tests).
5. Rapid owner changes, owner termination, malformed `INCR`, and a missing final property must cancel safely without reordered/corrupt rows or a wedged event loop (Task 5 transfer-state tests).

---

## Phase 1 file structure

```text
Cargo.toml, Cargo.lock, .gitignore
src/lib.rs
src/ipc/{mod.rs,protocol.rs,client.rs,server.rs}
src/bin/{clipboard.rs,clipboardd.rs}
src/daemon.rs
src/config/{mod.rs,paths.rs}
src/history/{mod.rs,model.rs,store.rs,migrations.rs,search.rs}
src/clipboard/{mod.rs,x11.rs,transfer.rs}
src/maintenance/{mod.rs,limits.rs}
packaging/systemd/clipboardd.service
tests/{ipc_protocol.rs,ipc_server.rs,history.rs,clipboard_transfer.rs}
```

Only create a file when its task first needs it. Keep prototype files under `prototypes/phase0/`; do not include them in the product library or runtime package.

## Phase 1 tasks

### Task 1: Cargo foundation and IPC wire protocol

**Files:** Create root `Cargo.toml`, `Cargo.lock`, `.gitignore`, `src/lib.rs`, `src/ipc/mod.rs`, `src/ipc/protocol.rs`, and `tests/ipc_protocol.rs`.

**Interfaces:**
- Produces `PROTOCOL_VERSION: u16 = 1`, `MAX_FRAME_SIZE: usize = 2 * 1024 * 1024`, `Request::{Ping, Status}`, `RequestEnvelope { protocol_version, request }`, `Response::{Pong, Status(DaemonStatus), Error(ErrorCode)}`, and matching `ResponseEnvelope`.
- Produces `DaemonStatus { daemon_version: String, uptime_seconds: u64, capture: CaptureState }`; `CaptureState::{Unavailable, Paused, Recording}` avoids claiming capture before the X11 backend exists.
- Produces `read_frame<R: Read, T: DeserializeOwned>(reader: &mut R) -> Result<T, FrameError>`, `write_frame<W: Write, T: Serialize>(writer: &mut W, message: &T) -> Result<(), FrameError>`, and `validate_protocol_version(version: u16) -> Result<(), ProtocolError>` using a 4-byte big-endian length and JSON body. `FrameError` distinguishes `Io`, `Empty`, `TooLarge`, `Truncated`, `MalformedJson`, and `Serialization`; `ProtocolError` carries received/supported versions without echoing frame contents.
- Consumes no later task APIs.

- [x] **Step 1: Write protocol tests** named `frame_round_trips_ping`, `rejects_zero_length_frame`, `rejects_frame_over_2_mib_before_reading_body`, `rejects_truncated_frame`, `rejects_malformed_json`, and `rejects_unknown_protocol_version`. Assert exact envelope values and error variants; the bounded outgoing-serialization test proves the serializer stops before exhausting an oversized message.
- [x] **Step 2: Run `cargo test --test ipc_protocol`;** the tests first failed on the missing protocol API, and the outgoing allocation regression failed against an unbounded `serde_json::to_vec` implementation before the fix.
- [x] **Step 3: Implement only the typed V1 envelopes, frame reader/writer, length checks before allocation, and version validator in the listed files.** Use `serde`/`serde_json`; do not add GTK or daemon behavior in this task.
- [x] **Step 4: Run `cargo fmt --all -- --check`, `cargo test --test ipc_protocol`, and `cargo clippy --all-targets -- -D warnings`;** all protocol tests pass and malformed lengths never allocate/read a body.
- [x] **Step 5: Commit the Cargo foundation and protocol tests** with message `feat: add versioned IPC protocol` and the required Junie co-author trailer.

### Task 2: Headless daemon, secure local socket, and user service

**Files:** Create `src/ipc/client.rs`, `src/ipc/server.rs`, `src/daemon.rs`, `src/bin/clipboard.rs`, `src/bin/clipboardd.rs`, `packaging/systemd/clipboardd.service`, `tests/ipc_server.rs`, and `tests/daemon_lifecycle.rs`; modify root manifest and `src/lib.rs`.

**Interfaces:**
- Consumes Task 1 envelopes and framing.
- Produces `pub fn runtime_socket_path() -> Result<PathBuf, SocketError>`, `pub fn runtime_socket_path_from(runtime_dir: Option<&Path>) -> Result<PathBuf, SocketError>`, `pub fn ensure_runtime_directory(xdg_runtime_dir: &Path) -> Result<PathBuf, SocketError>`, `pub fn bind_daemon_socket(path: &Path) -> Result<UnixListener, SocketError>`, `pub fn request(path: &Path, request: RequestEnvelope) -> Result<ResponseEnvelope, ClientError>`, and `pub fn handle_client(stream: UnixStream, started_at: Instant) -> Result<ServerAction, ServerError>`.
- V1 daemon responds to `Ping`, `Status`, and `Shutdown`; capture state is `Unavailable` until Task 5 initializes capture. `Shutdown` replies before closing the listener and removing only its own socket.

- [x] **Step 1: Write failing socket tests** `status_client_round_trips_with_daemon`, `socket_mode_is_0600`, `runtime_directory_mode_is_0700`, `active_socket_is_never_unlinked`, `stale_owned_socket_can_be_recovered`, `missing_xdg_runtime_dir_returns_error`, `symlinked_runtime_directory_is_rejected`, `insecure_runtime_directory_is_rejected`, and `non_socket_path_is_not_removed`. Use unique private `tempfile` runtime directories and never the user’s real runtime socket.
- [x] **Step 2: Run `cargo test --test ipc_server`;** the tests failed on the missing client/server APIs before implementation.
- [x] **Step 3: Implement the synchronous bounded server/client and `clipboardd`, `clipboard status`, and `clipboard daemon stop` commands.** Handle one connection at a time with a 2-second read/write timeout (the X11 and storage workers remain independent); reject symlink/non-socket paths; probe an existing socket before stale cleanup; remove only an owned stale socket; set restrictive permissions; do not log frame contents. Do not start/enable the service.
- [x] **Step 4: Add the process-level `daemon_cli_status_single_instance_and_stale_restart` test using hidden `--test-selection _JUNIE_TEST_CLIPBOARD` and temporary `XDG_RUNTIME_DIR`/`XDG_DATA_HOME`, plus the user unit** ordered after `graphical-session.target`, running as the current user, using the system journal, with `ExecStop=/usr/bin/clipboard daemon stop`, and without enabling it. Keep GTK absent from the daemon target; the test never reads the real selection or user database.
- [x] **Step 5: Run the nine socket tests and one process-lifecycle test, then `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test`;** verify mode bits, active-socket preservation, CLI status, single-instance rejection, graceful stop, and stale restart.
- [x] **Step 6: Commit** with message `feat: add headless daemon and local IPC` plus Junie trailer.

### Task 3: Versioned SQLite history and exact deduplication

**Files:** Create `src/config/{mod.rs,paths.rs}`, `src/history/{mod.rs,model.rs,store.rs,migrations.rs}`, and `tests/history.rs`; modify the manifest/library exports for reviewed `rusqlite` and `sha2` dependencies.

**Interfaces:**
- Produces `resolve_data_directory(xdg_data_home: Option<&Path>, home: Option<&Path>) -> Result<PathBuf, DataPathError>` resolving to `$XDG_DATA_HOME/clipboard` or `$HOME/.local/share/clipboard`, and `ensure_data_directory(app_directory: &Path) -> Result<PathBuf, DataPathError>` creating/validating that app directory as `0700`.
- Produces `Entry { id: i64, text: String, copied_at: i64, pinned: bool }`, `HistoryStore::open(path: &Path) -> Result<Self, HistoryError>`, `save_text(&mut self, text: &str, copied_at: i64) -> Result<SaveOutcome, HistoryError>`, `set_pinned(&mut self, id: i64, pinned: bool) -> Result<bool, HistoryError>`, `delete(&mut self, id: i64) -> Result<bool, HistoryError>`, `get_entry(&self, id: i64) -> Result<Option<Entry>, HistoryError>`, and bounded `list_recent(&self, limit: u16) -> Result<Vec<Entry>, HistoryError>`.
- Produces stable migration `PRAGMA user_version = 1`, a non-unique SHA-256 candidate index, exact text equality check on every digest match, 256 KiB item rejection without truncation, mode-`0600` database files, and symlink rejection.
- `SaveOutcome` distinguishes a new ID from an existing deduplicated ID. A digest index only narrows candidates; compare complete text before merging.

- [x] **Step 1: Write failing tests** `data_home_path_has_precedence`, `home_fallback_resolves_xdg_path`, `rejects_relative_data_home`, `creates_private_app_data_directory`, `rejects_symlink_app_data_directory`, `migration_creates_schema_and_sets_version`, `persists_unicode_multiline_text`, `database_file_mode_is_0600`, `database_uses_wal_journal_mode`, `rejects_symlink_database`, `duplicate_moves_existing_entry_to_top`, `duplicate_preserves_pin_state`, `stable_ids_survive_reopen`, `rejects_empty_text`, `rejects_oversized_text_without_truncating`, `accepts_entry_at_exact_byte_limit`, `delete_removes_entry_and_reports_missing`, and `list_recent_rejects_limit_over_100`. Use isolated temporary homes/databases and synthetic content only.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for Task 3; the focused tests were first executed after the implementation was in place. The collision unit test was also added with the implementation and passes. This is a process deviation, not a red/green claim; run focused tests red before implementation for every remaining behavior task.
- [x] **Step 3: Implement XDG path resolution, restrictive directory/database creation, version-1 migration, transactional insert/dedup/pin/delete/read operations, and bounded recent retrieval.** Use system SQLite through reviewed `rusqlite 0.39.0`; SHA-256 through reviewed `sha2 0.10.9`; compare the complete text on every digest hit.
- [x] **Step 4: Run all 18 integration tests and the collision unit test plus `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test`;** assert reopen persistence, exact UTF-8 bytes, stable IDs, exact file modes, WAL activation, and byte-limit boundaries.
- [x] **Step 5: Commit** with message `feat: persist versioned clipboard history` plus Junie trailer.

### Task 4: Search, paging, and mandatory quota enforcement

**Files:** Create `src/history/search.rs`, `src/maintenance/{mod.rs,limits.rs}`, add history/search tests, and modify history store/config.

**Interfaces:**
- Consumes Task 3 `HistoryStore`/`Entry`.
- Produces `HistoryStore::open_with_limits(path: &Path, limits: Limits) -> Result<Self, HistoryError>`; `Limits::default()` is 10,000 entries, 256 KiB/item, 50 MiB logical text bytes, 30-day retention, and periodic cleaning enabled.
- Produces `HistoryStore::search(query: &str, offset: u32, limit: u16) -> Result<Vec<EntrySummary>>`, `HistoryStore::page(offset: u32, limit: u16) -> Result<Vec<EntrySummary>>`, and `HistoryStore::get_text(id: i64) -> Result<Option<String>>`.
- `EntrySummary` carries ID, preview at most 512 UTF-8 bytes, copied time, and pin state; it never replaces stored text. Search query length is at most 4 KiB; page size at most 100.
- Produces `Limits { max_entries: u32, max_entry_bytes: usize, max_history_bytes: u64, retention_days: u16, periodic_cleaning: bool }`; `max_history_bytes` is a hard logical UTF-8 byte limit. Hard count/size checks run on every write independently of `periodic_cleaning`; actual SQLite/WAL/SHM sizes are reported separately.
- Produces `StorageUsage { entry_count: u64, logical_text_bytes: u64, database_bytes: u64, wal_bytes: u64, shm_bytes: u64 }`.

- [x] **Step 1: Add focused tests** `v1_database_migrates_to_fts_schema_v2`, `duplicate_moves_to_top_when_wall_clock_moves_backwards`, `search_finds_substring_inside_word`, `search_handles_unicode`, `short_query_fallback_finds_substring`, `query_is_parameterized`, `page_is_bounded`, `count_limit_applies_with_periodic_cleaning_off`, `byte_limit_applies_with_periodic_cleaning_off`, `pinned_rows_are_not_evicted`, `pinned_over_budget_rejects_new_capture`, `storage_usage_separates_logical_and_physical_bytes`, `rejects_search_query_over_4_kib`, and `preview_is_bounded_but_full_text_is_preserved`.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for Task 4; the focused search/quota tests were first executed after implementation. This is a process deviation, not a red/green claim; run focused tests red before implementation for every remaining behavior task.
- [x] **Step 3: Implement the v1-to-v2 migration with FTS5 trigram and monotonic `copy_order`, literal-safe substring search for queries of at least three Unicode characters, bounded `instr` fallback for shorter queries, 512-byte previews, 100-row pages, and transactional count/logical-byte enforcement.** Keep user copy timestamps unchanged; order recency by `copy_order`, initialized from legacy timestamp/id order. Keep scheduled retention/checkpoint work separate; periodic cleaning off must not disable hard quotas. Report database/WAL/SHM bytes without treating them as a strict cap.
- [x] **Step 4: Run the focused tests and all Rust quality gates;** verify exact source text survives preview generation and pinned-over-budget state is explicit.
- [x] **Step 5: Commit** Task 4 separately with message `feat: add bounded history search and quotas` plus Junie trailer. Task 3 is already in focused commit `2ae3d89`.

### Task 5: Bounded clipboard transfer state machine

**Files:** Create `src/clipboard/{mod.rs,transfer.rs}` and `tests/clipboard_transfer.rs`.

**Interfaces:**
- Consumes no display connection; all transfer logic is deterministic and unit-testable without X11.
- Produces `CaptureEvent { owner: u32, observed_at: i64, generation: u64, text: String }`, `IncrReceiver::new(owner: u32, generation: u64, observed_at: i64, expected_type: u32, expected_bytes: u32, started_at: Instant) -> Result<Self, TransferError>`, and `push_chunk(&mut self, actual_type: u32, format: u8, bytes: &[u8], now: Instant) -> Result<TransferProgress, TransferError>`.
- Produces `CaptureOrderer::{begin(owner: u32, observed_at: i64) -> Result<u64, TransferError>, complete(generation: u64, text: String) -> Result<Vec<CaptureEvent>, TransferError>, cancel(generation: u64) -> Result<Vec<CaptureEvent>, TransferError>}`; emits only complete generations in observed order.
- Limits: maximum 256 KiB payload, 8 active/uncommitted generations, 5-second inactivity timeout, 30-second hard deadline. Outgoing X11 chunks will be 16 KiB; incoming chunks may vary but aggregate bytes remain capped.

- [x] **Step 1: Write pure state-machine tests** `accepts_exact_limit_and_rejects_limit_plus_one`, `times_out_on_idle`, `aborts_after_hard_deadline`, `cancels_source_owner_death`, `rejects_wrong_type_or_format`, `rejects_missing_or_short_final_chunk`, `rejects_invalid_utf8_complete_text`, `valid_utf8_chunks_round_trip`, `ignores_superseded_generation`, `completed_generations_keep_observed_order`, `rapid_owner_changes_do_not_wedge_loop`, `caps_active_generations_at_eight`, and `malformed_transfer_does_not_block_next_transfer`.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for Task 5; the focused state-machine tests were first executed after implementation. This is a process deviation, not a red/green claim; run the X11 backend tests red before implementation.
- [x] **Step 3: Implement bounded INCR receive state and generation ordering.** Reject type/format mismatch, announced lengths over 256 KiB, accumulated lengths beyond the announcement, invalid UTF-8, idle/hard deadline expiry, owner death, and missing terminators. A failed generation must unblock later completed generations without emitting partial text.
- [x] **Step 4: Run the state-machine tests plus formatting, Clippy, and all tests;** verify chunk buffers remain bounded and capture order follows generation, not completion time.
- [x] **Step 5: Commit** with message `feat: add bounded clipboard transfer state` plus Junie trailer.

### Task 6: X11 clipboard ownership and Mio event integration

**Files:** Create `src/clipboard/x11.rs`, `examples/x11_custom_selection_probe.rs`, and `tests/x11_waker.rs`; modify the manifest, clipboard module, and architecture.

**Interfaces:**
- Consumes Task 5 `CaptureEvent`/transfer state; uses `x11rb` 0.14.0 with XFixes and `mio` 1.2.6 (`os-poll`, `os-ext`), no async runtime.
- Produces `ClipboardBackend::connect(display: Option<&str>) -> Result<(ClipboardBackend, ClipboardControl), BackendError>`, `ClipboardBackend::connect_with_selection(display: Option<&str>, selection_name: &str) -> Result<(ClipboardBackend, ClipboardControl), BackendError>` for synthetic tests, `ClipboardBackend::run<C: CaptureSink>(self, captures: C) -> Result<(), BackendError>`, and bounded `ClipboardControl::send(command: ClipboardCommand) -> Result<(), BackendError>` with `ClipboardCommand::{SetClipboardText(String), Pause, Resume, Shutdown}`.
- The sole event-loop thread owns the `RustConnection`; register `RustConnection::stream().as_raw_fd()` with `mio::Poll`, wake it through `mio::Waker`, and use the poll timeout for the nearest transfer deadline. Drain `poll_for_event()` before sleeping and after readiness. This avoids busy polling, a second X11 wake connection, and a timer thread.

- [x] **Step 1: Write the headless unit test** `mio_waker_releases_waiting_event_loop` without an X server. Do not put an active-display test in the default `cargo test` suite.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for Task 6; the Mio waker test was first executed after implementation. This is a process deviation, not a red/green claim; run the daemon/X11 integration tests red before Task 7 implementation.
- [x] **Step 3: Implement CLIPBOARD-only XFixes owner notifications, TARGETS/UTF-8/STRING conversion, ICCCM selection replies, bounded INCR send/receive, owner-generation cancellation, and pause/resume/restore commands.** Ignore PRIMARY and self-owned changes; never claim `CLIPBOARD_MANAGER`. Keep event-loop channels bounded and transfer/IPC processing separate from SQLite.
- [x] **Step 4: Run the Mio unit test and `CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 timeout 300s cargo run --locked --example x11_custom_selection_probe`** on the target display using `_JUNIE_TEST_CLIPBOARD`; never use real `CLIPBOARD`. Xvfb is unavailable and must not be installed without approval. Record real-app/clipboard-manager interoperability as a manual follow-up.
- [x] **Step 5: Run Rust quality gates and commit** with message `feat: monitor X11 clipboard ownership` plus Junie trailer.

### Task 7: Connect daemon IPC, history worker, and clipboard backend

**Files:** Create `src/history/worker.rs`, `tests/daemon_integration.rs`, and `examples/daemon_custom_selection_probe.rs`; modify `src/history/mod.rs`, `src/clipboard/transfer.rs`, `src/clipboard/x11.rs`, `src/daemon.rs`, `src/ipc/{protocol.rs,server.rs}`, and `src/bin/clipboard.rs`.

**Interfaces:**
- Consumes Tasks 1–6. Extend V1 with `Request::{Page { offset, limit }, Search { query, offset, limit }, GetText { id }, Restore { id }, Pause, Resume, Pin { id, pinned }, Delete { id }}` and `Response::{Entries(Vec<EntrySummary>), Text(Option<String>), Ack, Changed(bool)}`; keep `Ping`, `Status`, and `Shutdown` compatible. Derive serde for `EntrySummary`.
- Produces `HistoryClient::spawn(store: HistoryStore, queue_capacity: usize) -> Result<(HistoryClient, JoinHandle<()>), HistoryWorkerError>`, `HistoryClient::{try_capture, page, search, get_text, set_pinned, delete, shutdown}`, and a bounded `CaptureSink` implementation over the history-command channel.
- Produces `ClipboardControl::new(sender: SyncSender<ClipboardCommand>, waker: X11EventWaker)` for the daemon/test harness and `DaemonService::new(history: HistoryClient, clipboard: ClipboardControl, started_at: Instant)` plus `handle_request(&mut self, request: Request) -> Result<Response, ServerError>` for status/history/restore/pause/resume dispatch.
- Produces `serve_with_handler(listener: UnixListener, socket_path: &Path, handler: impl FnMut(Request) -> Result<Response, ServerError>)` and `daemon::run_with_paths(runtime_dir: &Path, data_dir: &Path, selection_name: &str)`; packaged `clipboardd` uses `CLIPBOARD`. Tests/examples pass only `_JUNIE_TEST_CLIPBOARD`.

- [x] **Step 1: Add integration tests** `daemon_status_reports_capture_state`, `capture_persists_and_searches_through_ipc`, `restore_command_does_not_create_capture_loop`, `daemon_restarts_with_history_persisted`, and unit test `bounded_queue_reports_overload`. They use temporary data/runtime directories and synthetic `CaptureEvent`s; default tests do not start a `CLIPBOARD` backend.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for Task 7; the daemon/worker integration tests were first executed after the APIs were wired. This is a process deviation; focused tests for future behavior work must run red first.
- [x] **Step 3: Implement one SQLite worker with a bounded command queue, the IPC dispatcher and versioned request/response variants, and daemon lifecycle that connects X11 capture directly through `CaptureSink`.** X11 never waits for SQLite; queue overload is observable and clipboard text is never logged.
- [x] **Step 4: Add `daemon_custom_selection_probe`** to start `run_with_paths`, capture an external synthetic selection, issue IPC restore, read restored owner data, and assert the resulting selection event is not re-captured. It never uses real `CLIPBOARD`; no desktop service/shortcut is enabled.
- [x] **Step 5: Run all Rust quality gates and the manual custom-selection daemon example;** persistence across worker restart, search/page over IPC, graceful stop, and no clipboard feedback loop all pass.
- [x] **Step 6: Commit** with message `feat: connect daemon history and clipboard` plus Junie trailer.

## Later milestones (task-level plans are added when entering each phase)

- **Phase 2:** GTK4 search popup, pinned/recent list, selection, full preview, keyboard navigation, pin/delete/restore, Catppuccin Mocha, responsive 10,000-entry behavior, prior-focus manual check.
- **Phase 3:** GNOME manual custom shortcut `Super+Shift+V`, collision recheck, user service login/logout/restart, settings/pause/exclusions, explicit no-desktop-write UX.
- **Phase 4:** optional scheduled cleaning (mandatory quotas remain), WAL/page maintenance, age/Zstandard streaming backup, Secret Service setup, passphrase-protected recovery export/import, missed-schedule catch-up, verified rotation/restore, JSON import/export, confirmed data+backup deletion.
- **Phase 5:** dependency/security/license review, `cargo-audit` when available/approved, release benchmarks (daemon and GUI RSS/PSS, startup/search/backup/cleaning), manual GNOME compatibility, Debian packaging/upgrade/uninstall/purge.

## Phase 1 completion gate

Phase 1 completes only when `clipboardd` is GTK-free and rootless; the versioned/bounded local IPC is tested before GUI integration; X11 capture/restore/INCR/race/timeout behavior is covered with safe synthetic tests; history/search/pin/migration/persistence pass; count/storage enforcement remains active with optional cleaning disabled; and all applicable formatting, clippy, tests, and release build pass. No shortcut or persistent service is enabled by development tests.

## Phase 2 plan: Native GTK4 popup

**Goal:** Deliver the search-first GTK4 floating window on the verified GNOME/X11 target, using the existing daemon/IPC contract and without leaving the GUI process resident after the popup closes.

**Architecture:** Keep `clipboardd` GTK-free. The `clipboard` executable gains a unique GTK `Application`; `clipboard toggle` activates the existing instance and toggles its popup. One bounded background worker handles IPC; all GTK widgets stay on the main thread.

**Tech Stack:** GTK4/gtk4-rs `0.11.5`, feature `v4_8`, against GTK `4.8.3`; GLib main loop; existing clap/Unix IPC. No WebView, JavaScript, or new async runtime.

**Spec:** `GOALS.md` Sections 5.3–5.5 and `ARCHITECTURE.md` Process boundaries; Phase 0 GUI evidence in `prototypes/phase0/README.md`.

### Phase 2 Global Constraints

- Use a native undecorated GTK4 window; the window manager/compositor decides placement. Do not bypass focus policy or change GNOME settings.
- Catppuccin Mocha; compact search-first layout; pinned/recent groups; selected-row highlight; text preview, relative time, pin/delete actions, recording indicator, and shortcut hints.
- Focus search on open; Down/Up select results, Enter restores then closes, Escape closes without restore. No automatic paste.
- The daemon remains responsible for clipboard ownership after the GUI closes. GUI IPC is asynchronous from GTK and bounded; no clipboard text in logs.
- Use synthetic entries/tests; never inspect/use the real clipboard. Do not register the GNOME shortcut or enable services during development.
- GTK 4.8.3/gtk4-rs 0.11.5 `v4_8` are installed; WM active/focus behavior varied in Phase 0. Manually distinguish GTK child focus from WM activation.

### Task 8: GTK application shell and floating popup

**Files:** Create `src/gui/window.rs`, `src/gui/theme.css`, and `tests/gui_model.rs`; modify `Cargo.toml`, `src/gui/mod.rs`, and `src/bin/clipboard.rs`.

**Interfaces:**
- Produces `APPLICATION_ID = "io.github.agusheryanto182.LinuxClipboardManager"` and the `clipboard toggle` command, which runs the unique GTK application and toggles its window.
- Produces `SelectionModel::replace(ids: &[i64])`, `selected_id() -> Option<i64>`, `move_up() -> Option<i64>`, and `move_down() -> Option<i64>`; no results select none, and movement stops at list boundaries without wrapping.
- Produces a compact undecorated search-entry/scroll-list shell, Catppuccin Mocha CSS, and focuses the search entry after present. GTK initializes only for UI commands.

- [x] **Step 1: Write failing tests** `toggle_subcommand_parses`, `empty_results_have_no_selection`, `refresh_selects_first_result`, `move_down_stops_at_last_result`, and `move_up_stops_at_first_result`.
- [x] **Step 2: Run `cargo test --locked --bin clipboard --test gui_model`;** the tests first failed on the missing toggle/model APIs.
- [x] **Step 3: Implement only the GTK app shell, toggle activation, selection model, and CSS.** Configure gtk4-rs as optional feature `gui` with `v4_8`; keep GTK references out of `clipboardd` and verify its release link set.
- [x] **Step 4: Run the manual `gtk_daemon_toggle_probe` on GNOME/X11;** confirm a visible popup, search child focus, second invocation closes it, and closing the popup does not stop the synthetic `clipboardd`. Do not register a global shortcut.
- [x] **Step 5: Run all Rust quality gates and commit** with message `feat: add GTK clipboard popup shell` plus Junie trailer.

### Task 9: Bounded asynchronous history/search model

**Files:** Create `src/gui/worker.rs`, `src/gui/results.rs`, and `tests/gui_worker.rs`; modify `src/gui/window.rs`.

**Interfaces:**
- Produces `UiQuery { generation: u64, query: String, offset: u32, limit: u16 }`, `UiResult { generation: u64, result: Result<Vec<EntrySummary>, String> }`, and `GuiWorker::spawn(socket_path: PathBuf) -> Result<Self, GuiWorkerError>`, `submit_query(&self, query: String, offset: u32, limit: u16) -> Result<u64, GuiWorkerError>`, `try_take_result(&self) -> Option<UiResult>`, and `shutdown(&mut self)`.
- Produces `SearchResults::{begin(generation), apply(result) -> bool, entries()}`; results older than the current generation are rejected.
- Coalesce pending search to the newest query with a `Mutex`/`Condvar` latest-query slot and a single bounded result slot. GTK submits work without blocking and ignores stale generations.
- Empty search uses paged `Request::Page`; nonempty search uses `Request::Search`. Request full text only for the selected entry.

- [x] **Step 1: Write tests** `latest_query_replaces_pending_query`, `stale_generation_is_not_rendered`, `empty_query_requests_page`, `nonempty_query_requests_search`, `page_request_is_bounded`, and `worker_queries_over_isolated_ipc` against the real mailbox/result-model/request-builder and Unix protocol with synthetic `EntrySummary` values.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for Task 9; the focused worker tests were first executed after implementation. This is a process deviation; remaining behavior work must run tests red first.
- [x] **Step 3: Implement one background IPC worker, bounded latest-query/result slots, generation checks, pinned/recent grouping, and relative-time formatting.** Pump completed results onto the GTK main loop at a 25 ms cadence only while the popup is open; do not block GTK on socket I/O.
- [x] **Step 4: Run focused worker tests and `CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_INCREMENTAL=0 cargo run --locked --release --example search_10k_benchmark`;** the warm release search returned 20 of 10,000 synthetic entries in 10,877 µs on this run, meeting the 50 ms target without making the target a correctness gate.
- [x] **Step 5: Run Rust gates and commit** with message `feat: add asynchronous clipboard history search` plus Junie trailer.

### Task 10: Keyboard actions, previews, and privacy controls

**Files:** Modify `src/gui/{window.rs,model.rs,worker.rs,results.rs}`; extend `tests/{gui_model.rs,gui_worker.rs}`.

**Interfaces:**
- Consumes Task 8 `PopupController`/`SelectionModel` and Task 9 `GuiWorker`.
- Produces `UiAction::{GetText { id }, Restore { id }, Pin { id, pinned }, Delete { id }, Pause, Resume, Status}`, `UiActionTicket { id, action, try_take_result }`, and `GuiWorker::submit_action` with an eight-action bounded queue and one-slot reply per action.
- Produces sequential bounded-page append on near-bottom scrolling; a page is accepted only for the current search generation and the next expected offset.
- `PopupController::handle_key` maps Enter to restore for the selected ID and Escape to close; `delete_selected(false)` returns `ConfirmationRequired`; recording toggle remains available while paused.
- Selected full text is requested by ID and rendered in a read-only preview; Enter closes only after restore acknowledgement. Pin/delete actions refresh the current query.

- [x] **Step 1: Add focused tests** `enter_requests_restore_for_selected_id`, `escape_closes_without_restore`, `pin_action_targets_selected_id`, `delete_requires_confirmation`, `delete_confirmation_keeps_original_id_after_results_refresh`, `pause_control_remains_available_when_paused`, `search_results_append_sequential_pages`, `stale_search_page_is_rejected`, `worker_page_request_preserves_generation`, `action_worker_restores_selected_id`, `action_worker_returns_full_text_for_preview`, and `action_queue_is_bounded`.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for Task 10; the focused action/paging tests were first executed after implementation. This is a process deviation and is not claimed as red/green.
- [x] **Step 3: Implement the bounded action queue and IPC mapping, row actions, full preview fetched by ID, keyboard controller, recording indicator, pause/resume action, and compact shortcut/settings-access popover.** Keep detailed settings editing for Phase 3.
- [ ] **Step 4: Manually verify keyboard flow and focus restoration on GNOME/X11 with synthetic history, including long Unicode/multiline preview and delete confirmation; never use real clipboard contents as fixtures.** Not performed in this session: `xdotool` is unavailable and was not installed, and no key events were injected into an unverified active window. The custom popup probe remains available for a human-run check.
- [x] **Step 5: Run the full Rust quality gates and commit** with message `feat: add keyboard clipboard history actions` plus Junie trailer. Record cold/warm GUI launch and RSS/PSS measurements in Phase 5, not as Task 10 acceptance.

## Phase 3 plan: Settings and desktop integration

**Goal:** Persist privacy and resource settings, apply safe changes to the running daemon, and provide native desktop/startup integration without silently changing GNOME or enabling a service.

**Architecture:** Add one validated XDG TOML settings store. Route settings through the existing bounded IPC and history worker; apply history-limit changes transactionally. Keep the systemd user unit and desktop entry as package artifacts, but leave shortcut assignment and service enablement as explicit user actions.

**Tech Stack:** `toml` 1.2.3 (MIT OR Apache-2.0, Rust 1.85 MSRV), existing `serde`, standard-library filesystem/atomic rename, existing clap/Unix IPC/systemd unit. No keyring credentials are persisted in TOML.

**Defaults:** Shortcut `Super+Shift+V`; automatic startup off until the user enables the packaged unit; recording on; 10,000 rows; 256 KiB/item; 50 MiB logical history bytes; 30-day unpinned retention; cleaning on; automatic backup off until secure key setup; daily frequency; 3 retained; 150 MiB backup target; theme Mocha; empty exclusions.

### Phase 3 Global Constraints

- Never write dconf, register a GNOME custom shortcut, enable a user service, or install packages in tests/development. Provide manual instructions and collision checks only.
- Config files/directories stay XDG-local and user-only (`0600`/`0700`); atomic replacement must preserve the prior valid file on write failure.
- Reject malformed/unknown/invalid settings; do not silently reset corrupted configuration. Never store clipboard text, encryption keys, or passphrases in settings.
- A limit reduction that cannot be met without removing pinned entries fails atomically and reports the pin conflict. Recording/pause remains accessible while paused.

### Task 11: Validated XDG settings store

**Files:** Create `src/config/settings.rs` and `tests/settings.rs`; modify `src/config/{mod.rs,paths.rs}`, `Cargo.toml`, `Cargo.lock`, and `ARCHITECTURE.md`.

**Interfaces:**
- Produces `AppSettings { global_shortcut: String, automatic_startup: bool, recording_enabled: bool, max_history_entries: u32, max_entry_bytes: usize, max_history_bytes: u64, retention_days: u16, automatic_cleaning: bool, automatic_backup: bool, backup_frequency_days: u16, backup_retention: u8, backup_storage_bytes: u64, backup_location: Option<PathBuf>, excluded_applications: Vec<String>, theme: ThemePreference }` with `#[serde(default, deny_unknown_fields)]`.
- Defaults: `Super+Shift+V`, automatic-startup preference off until the user opts in, recording/cleaning true, 10,000 entries, 256 KiB/item, 50 MiB logical history, 30 days, automatic backup false, 1-day schedule, 3 retained, 150 MiB backup target, default backup path from XDG data, no exclusions, Mocha theme.
- Produces `resolve_config_directory(xdg_config_home, home)`, `ensure_config_directory(path)`, `SettingsStore::open(config_directory)`, `load_or_default()`, `save_atomic(settings)`, and `AppSettings::validate()`.
- Missing config returns in-memory defaults and is not written until user change; corrupt, unknown, symlink, ownership, or mode errors never overwrite the existing config.

- [x] **Step 1: Write failing tests** `defaults_match_goal_values`, `rejects_zero_or_oversized_limits`, `rejects_unknown_fields`, `loads_existing_toml`, `writes_mode_0600`, `config_directory_is_0700`, `writes_atomically_and_reloads`, and `corrupt_file_is_preserved` with private temporary XDG directories.
- [x] **Step 2: Run `cargo test --locked --test settings`** and confirm the missing settings API fails before implementation.
- [x] **Step 3: Add the pinned TOML dependency and implement validated serialization plus same-directory temporary write/fsync/rename.** Restrict temporary file permissions and remove only the temporary file created by this operation on failure.
- [x] **Step 4: Run settings tests and Rust quality gates;** inspect file/dir modes and verify a failed write leaves the prior config intact.
- [x] **Step 5: Commit** with message `feat: add private TOML settings store` plus Junie trailer.

### Task 12: Live settings IPC and CLI

**Files:** Modify `src/history/{store.rs,worker.rs}`, `src/daemon.rs`, `src/bin/clipboardd.rs`, `src/ipc/{protocol.rs,server.rs}`, and `src/bin/clipboard.rs`; update the two synthetic daemon examples and process-test XDG setup; extend `tests/settings_ipc.rs`.

**Interfaces:**
- Extend V1 with `GetSettings` and validated `UpdateSettings { settings: AppSettings }`; return active settings without clipboard content.
- `HistoryStore::update_limits(limits: Limits)` checks whether unpinned eviction can satisfy new caps and atomically updates in-memory limits without deleting data during the settings transaction. The new limits enforce on every subsequent capture; pinned-only overage rejects the settings change.
- `run_with_paths(runtime_root, config_directory, data_directory, selection_name)` loads only the supplied/XDG config directory. All process tests and examples pass private config/data/runtime directories and a non-`CLIPBOARD` selection.
- Provide `clipboard config show` and `clipboard config set KEY VALUE`; do not log config or clipboard values.
- Automatic backup remains disabled and requests to enable it fail with secure-setup-required until key retrieval/recovery exists. Startup remains a persisted preference until the user manually enables the unit.

- [x] **Step 1: Add settings IPC tests** `settings_get_returns_defaults`, `valid_update_persists_across_restart`, `invalid_update_keeps_previous_file`, `lowered_limits_apply_without_restart`, `pinned_conflict_preserves_old_limits`, `secure_backup_enablement_requires_setup`, `recording_update_routes_to_clipboard_backend_and_status`, and CLI config show/set privacy tests.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for Task 12; focused tests were first run after service wiring. This is a process deviation; future behavior work must run tests red before implementation.
- [x] **Step 3: Route validated updates through the worker;** apply history limits and recording state without daemon restart. Preserve prior config/limits on validation, pinned-capacity, or persistence errors.
- [x] **Step 4: Run settings IPC tests and process lifecycle tests with private XDG paths;** do not enable the user service or modify GNOME settings.
- [x] **Step 5: Run all Rust quality gates.** Commit this task together with Task 13 because live settings IPC, settings actions, and the GTK editor share `AppSettings` and worker changes.

### Task 13: GTK settings and privacy controls

**Files:** Create `src/gui/settings.rs` and a synthetic WM_CLASS/GTK settings probe; modify `src/gui/{worker.rs,window.rs,model.rs}`, `src/config/settings.rs`, `src/clipboard/x11.rs`, `src/daemon.rs`, `src/bin/clipboard.rs`, and `tests/{gui_worker.rs,gui_model.rs,settings.rs}`.

**Interfaces:**
- Extend `UiAction`/`UiActionResponse` for `GetSettings`/`UpdateSettings`; load `AppSettings` asynchronously and submit changes through V1 IPC.
- Produces `SettingsForm::from_settings(&AppSettings) -> SettingsForm` and `into_settings(self) -> Result<AppSettings, SettingsValidationError>` for validated GTK field mapping.
- Provide fields for shortcut, startup preference, recording, history limits/retention/cleaning, backup schedule/retention/location, application exclusions, and theme. Keep automatic backup disabled until secure setup.
- Sensitive-hint control is explanatory/disabled on the current X11 backend because no universal reliable hint is available; application exclusions use best-effort `WM_CLASS` matching only when an owner window exposes that property.
- The recording pause/resume action and privacy status remain visible and usable in the paused state.

- [x] **Step 1: Add focused tests** `settings_form_round_trips_config`, `settings_form_rejects_invalid_shortcut`, `wm_class_exclusion_matches_owner_metadata`, `settings_action_loads_defaults`, `settings_action_updates_persisted_value`, `invalid_setting_update_is_reported`, and `paused_state_keeps_privacy_controls_enabled`.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for the GTK form/action wiring; the WM_CLASS helper did have a red run. This process deviation is recorded.
- [x] **Step 3: Add a compact GTK settings dialog with validation and asynchronous IPC;** apply exclusions via best-effort X11 `WM_CLASS` and keep unsupported sensitive-hint/automatic-backup controls disabled and explained. No key, passphrase, or clipboard text field is added.
- [ ] **Step 4: Manually verify the settings dialog and paused privacy controls on GNOME/X11 with a temporary config directory;** only the dialog’s synthetic-default visual smoke test ran. Integrated save/pause interaction remains unverified because `xdotool` is unavailable; do not install it or use the real clipboard.
- [x] **Step 5: Run quality gates and commit** with message `feat: add GTK settings controls` plus Junie trailer. Commit with Task 12 because the settings IPC/action worker and form share `AppSettings`/worker changes.

### Task 14: Manual desktop/startup integration artifacts

**Files:** Add/update `packaging/desktop/clipboard.desktop`, `packaging/systemd/clipboardd.service`, `docs/desktop-integration.md`, and `README.md`.

**Interfaces:**
- Desktop entry invokes `clipboard toggle`; the systemd user unit starts GTK-free `clipboardd` after `graphical-session.target` with user-only runtime permissions and orderly stop.
- Manual instructions check shortcut collisions and explain assigning `Super+Shift+V` in GNOME Settings, enabling/disabling the user unit, and data-preserving uninstall. Application/tests never write dconf or enable services.

- [x] **Step 1: Add file/metadata tests** for desktop `Exec`/`TryExec`, service targets/umask/ExecStart/ExecStop, and manual instructions naming the configured executable.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for Task 14; the tests were first executed after the metadata/docs existed. `systemd-analyze verify` is expected to report missing `/usr/bin` package binaries until packaging.
- [x] **Step 3: Add desktop metadata and manual setup instructions** without running `systemctl enable`, changing dconf, or installing the files into user/system directories.
- [x] **Step 4: Run quality gates and commit** with message `docs: add manual GNOME desktop integration` plus Junie trailer. `systemd-analyze verify` still reports missing `/usr/bin` package binaries before installation; do not install/enable the unit in development.

## Phase 4 plan: Maintenance and encrypted backup

**Goal:** Add self-maintaining history and recoverable encrypted local backups while keeping mandatory capture quotas independent of scheduled cleaning.

**Architecture:** Keep SQLite ownership in the existing history worker. Maintenance/backup runs on bounded daemon commands and one scheduler thread; no work may block X11 capture or GTK. Snapshot through SQLite's online backup API, then compress and age-encrypt to an app-owned partial file before verification and atomic publish.

**Safety:** All tests/probes use synthetic data and private temp paths. Never read or modify the user's actual keyring, clipboard, or backups. Do not leave plaintext snapshots, key files, or passphrases on disk; do not enable automatic backup until a secure key source and recovery export are explicitly configured.

### Task 15: Cleaning engine and storage reporting

**Files:** Create `src/maintenance/cleaner.rs` and `tests/maintenance.rs`; modify `src/maintenance/mod.rs`, `src/history/{store.rs,worker.rs}`, `src/ipc/{protocol.rs,server.rs}`, `src/daemon.rs`, and `src/bin/clipboard.rs`.

**Interfaces:**
- Produces `MaintenanceReport { dry_run, expired_removed, limit_evicted, pinned_blocked, logical_before, logical_after, physical_before, physical_after, completed_at }` and `HistoryStore::clean(now_ms: i64, dry_run: bool) -> Result<MaintenanceReport, HistoryError>`.
- Produces bounded IPC `Request::Clean { dry_run }` / `Request::Storage` with typed report/usage responses and CLI `clipboard clean [--dry-run]` / `clipboard storage`.
- Remove expired unpinned entries first; simulate count/logical-quota eviction in dry-run; preserve pins and report pin-blocked capacity. Report SQLite/WAL/SHM bytes separately. Periodic cleaning must not disable per-capture quotas.

- [x] **Step 1: Add synthetic tests** `clean_removes_expired_unpinned`, `dry_run_reports_but_does_not_delete`, `clean_evicts_oldest_unpinned_for_count_and_bytes`, `clean_reports_pinned_block`, `pinned_capacity_error_is_preserved_when_limits_cannot_be_met`, `storage_reports_logical_and_physical`, `clean_dry_run_and_storage_are_available_over_ipc`, and `maintenance_cli_reports_usage_without_content`.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for Task 15; focused maintenance tests first ran after implementation. This is recorded rather than claimed as red/green.
- [x] **Step 3: Implement transaction-safe cleaning/reporting and `clean`/`storage` IPC/CLI.** Do not VACUUM after every capture; use a passive WAL checkpoint and defer full reclamation policy to measurements.
- [x] **Step 4: Run tests with temporary SQLite databases and synthetic rows, including dry-run and pinned cases;** record logical/physical measurements in the report.
- [x] **Step 5: Run all Rust gates and commit** with message `feat: add history cleaning and storage reporting` plus Junie trailer.

### Task 16: Nonblocking automatic maintenance scheduler

**Files:** Create `src/maintenance/scheduler.rs` and `tests/maintenance_scheduler.rs`; add history migration 3 for maintenance metadata; modify `src/history/{store.rs,worker.rs}`, `src/maintenance/limits.rs`, `src/daemon.rs`, `src/ipc/protocol.rs`, and settings IPC.

**Interfaces:**
- Produces `MaintenanceScheduler::spawn(history: HistoryClient, enabled: bool)`, `MaintenanceControl::{set_enabled, shutdown}`, and `HistoryClient::last_maintenance_at`; one thread waits on a `Condvar`/timeout and never busy-waits.
- Adds migration 3 for a last-successful-maintenance timestamp and exposes it in `StorageUsage`/CLI. A live manual/automatic clean updates it atomically; dry-run does not.
- Startup runs one catch-up if enabled and no successful cleaning occurred within the last 24 hours; periodic interval is daily. Toggling cleaning on requests an immediate catch-up; disabled mode waits indefinitely until re-enabled or stopped.
- `run_with_paths` owns the scheduler lifecycle, and `DaemonService` sends setting changes to `MaintenanceControl`. The scheduler invokes clean through the history worker, not the X11 thread.
- Capture quotas remain in `HistoryStore::save_text` regardless of scheduler state. Manual clean remains available while automatic cleaning is off.

- [x] **Step 1: Add synthetic tests** `disabled_scheduler_keeps_capture_quotas`, `scheduled_clean_runs_after_interval`, `missed_schedule_catches_up_once`, `manual_clean_works_when_scheduler_disabled`, `last_maintenance_persists_across_reopen`, `shutdown_stops_scheduler`, and `settings_toggle_enables_scheduler_catch_up`.
- [x] **Step 2: Run scheduler tests red** before adding the thread; the initial target failed because the scheduler module/API were absent.
- [x] **Step 3: Implement the bounded scheduler and clean IPC;** maintenance runs through the history worker and never holds the X11 event thread.
- [x] **Step 4: Verify startup/interval/catch-up with deterministic clock tests and exercise `run_with_paths` using temporary XDG directories and a private selection.** The daemon capture/restore probe passed with startup cleaning enabled.
- [x] **Step 5: Run Rust gates and commit** with message `feat: schedule background history maintenance` plus Junie trailer.

### Task 17: Compressed authenticated backup creation and key setup

**Files:** Create `src/backup/{mod.rs,format.rs,keys.rs,writer.rs,worker.rs}`, `tests/backup_creation.rs`, and `tests/backup_ipc.rs`; modify `Cargo.toml`, `Cargo.lock`, config settings, IPC, daemon, CLI, and documentation.

**Validated API candidates:** `age` 0.13.0 (MIT OR Apache-2.0, Rust 1.87+) PQ/scrypt recipients; `zstd` 0.14.5 (BSD-3-Clause, Rust 1.64) streaming encoder; `secret-service` 6.0.0 (MIT OR Apache-2.0, Rust 1.89) blocking RustCrypto DH session; `rusqlite` 0.39.0 online backup/serialization; `rpassword` 7.3.1 hidden prompt; and `zeroize` 1.9.2 for IPC passphrase handling. Use in-memory SQLite backup; no plaintext snapshot file is created.

**Interfaces:**
- Use `age` 0.13.0 PQ identities/recipients for new backups with default legacy features disabled. Use `zstd` 0.14.5 with `pkg-config` for system `libzstd`, and `secret-service` 6.0.0 with `crypto-rust`/blocking API. `keyring` 4.2.0 was evaluated; direct Secret Service gives explicit DH session and item attributes without adding a keyring abstraction.
- Enable only `rusqlite` `backup`/`serialize` features needed for a consistent in-memory online snapshot. Verify exact APIs against the pinned versions before code.
- Produces `HistoryStore::snapshot_bytes()` and `SettingsStore::serialize()`; versioned `BackupHeader` carries SQLite/config lengths and independent digests. `encrypt_backup(database, config, schema_version, created_at, recipient)`, `decrypt_backup(ciphertext, identity)`, and `write_verified_backup(path, database, config, ...)` preserve both history and configuration.
- Cap the SQLite image at 64 MiB and config at 64 KiB; bound decrypted plaintext to header+both caps. Publish only verified encrypted bytes; never write a plaintext snapshot to disk.
- Produces an explicit `SecretServiceKeyStore::{create_identity, load_identity}` item in the default collection using a stable app-specific attribute and an encrypted DH session. Do not enumerate, read, or alter unrelated keyring entries.
- Produces one bounded `BackupWorker`; `CreateBackup`/`SetupBackupKey` return a job ID immediately and `BackupStatus` polls a bounded status slot. GTK/search IPC stays responsive while snapshot, scrypt, compression, and encryption run.
- Produces a versioned backup header containing schema/format versions, timestamps, and integrity metadata; obtain a consistent SQLite online backup, stream Zstandard compression into age authenticated encryption, and publish only after decrypt/decompress/integrity verification.
- Automatic backup remains disabled without Secret Service access and a user-confirmed portable recovery identity export. Add secure settings/key setup UX; never store the private identity/passphrase in TOML or logs.

- [x] **Step 1: Add synthetic tests** `snapshot_includes_wal_entries`, `encrypted_backup_round_trips_config_and_history`, `wrong_identity_is_rejected`, `corrupt_ciphertext_is_rejected`, `passphrase_backup_round_trips`, `passphrase_backup_rejects_wrong_passphrase`, `backup_ipc_status_remains_responsive`, `partial_backup_is_removed_after_write_failure`, `backup_mode_is_0600`, and `automatic_backup_stays_disabled_without_secure_identity`. Test-first deviation: no pre-implementation red run was performed for Task 17; focused tests first ran after implementation.
- [x] **Step 2: Verify official pinned-version `age`, Zstandard, Secret Service, and `rusqlite` API/feature documentation;** age PQ/scrypt, Zstandard streaming, blocking Secret Service, and SQLite online snapshot were validated against synthetic data. `cargo-audit` is unavailable, so dependency advisory review remains for Phase 5.
- [x] **Step 3: Implement streaming snapshot→Zstandard→age, a private Secret Service key item and passphrase-protected manual backup;** do not access the user's existing keyring in tests. Automatic backup remains disabled pending recovery export.
- [x] **Step 4: Run creation/decryption tests under temp directories;** verify both database and config payloads, authenticated failure, file permissions, no plaintext temp file, and responsive IPC.
- [x] **Step 5: Run all Rust gates and commit** with message `feat: add encrypted local backups` plus Junie trailer.

### Task 18: Backup listing and verified rotation

**Files:** Create `src/backup/rotation.rs` and `tests/backup_rotation.rs`; modify `src/backup/{manager.rs,worker.rs}`, `src/ipc/{protocol.rs,server.rs}`, `src/daemon.rs`, `src/bin/clipboard.rs`, and `README.md`.

**Interfaces:**
- Produces `BackupInfo { file_name, bytes, created_at }`, `BackupManager::list_backups()`, and `rotate(max_retained, storage_budget)`.
- `clipboard backup list` reports metadata only; never prints decrypted clipboard/settings content.
- Rotation runs only after a newly published backup is fully verified, removes only application-owned regular `backup-*.age` files, honors count/combined-byte budgets, and never removes the last verified backup. If the newest backup alone exceeds the budget, report the overage and preserve it.

- [x] **Step 1: Add synthetic tests** `lists_only_private_regular_backup_files`, `rotation_keeps_newest_retention_count`, `rotation_respects_storage_budget_and_keeps_newest`, `rotation_preserves_newest_when_it_alone_exceeds_budget`, and `rotation_never_removes_unrelated_files`.
- [x] **Step 2: Record test-first status.** No pre-implementation red run was performed for Task 18; the rotation tests first ran after implementation. This is recorded rather than claimed as red/green.
- [x] **Step 3: Implement list/rotation and bounded IPC/CLI.** Do not rotate until the new backup's decrypt/integrity verification has completed.
- [x] **Step 4: Run tests for a failed replacement, oversized newest backup, and retention/budget boundaries.**
- [x] **Step 5: Run Rust gates and commit** with message `feat: rotate encrypted clipboard backups` plus Junie trailer.

### Task 19: Confirmed backup restore and recovery snapshot

**Files:** Create `src/backup/restore.rs` and `tests/backup_restore.rs`; modify `src/history/{store.rs,worker.rs}`, `src/backup/{manager.rs,worker.rs}`, IPC, daemon, CLI, `src/gui/{worker.rs,window.rs,settings_dialog.rs}`, and documentation.

**Interfaces:**
- Produces `BackupCredentials::{SecretService, Passphrase(SecretString)}`, `BackupManager::restore(file_name, credentials, history, settings)`, and `RestoreReport`; accepts only a basename returned by `list_backups` and creates a verified encrypted recovery snapshot before replacement where storage permits.
- Extend `HistoryStore::restore_snapshot(database_bytes, limits)` and history-worker command so validation, quota preflight, FTS rebuild, and row replacement run in one SQLite transaction.
- Provide a GTK backup list/restore dialog showing only file names, dates, and sizes; accept an optional hidden passphrase, require a visible confirmation, and poll restore job status asynchronously.
- Deserialize/validate a restored SQLite snapshot in memory, then replace history transactionally through the history worker; apply validated settings with rollback on error. Pause writes during restore and resume afterward.
- CLI/UI destructive restore requires explicit confirmation; authentication/corruption/interruption failures leave current history/config intact.

- [x] **Step 1: Add synthetic tests** `restores_valid_history_and_config_with_recovery_snapshot`, `wrong_identity_preserves_current_history_and_config`, `corrupt_backup_preserves_current_history_and_config`, `incompatible_database_schema_is_rejected`, `interrupted_restore_transaction_preserves_existing_history`, `unsafe_backup_path_is_rejected`, and GUI-worker list/start/poll restore action tests.
- [x] **Step 2: Run isolated restore tests red** with two synthetic databases and temporary backup/config paths; the missing restore APIs failed before implementation.
- [x] **Step 3: Implement validated transactional restore and recovery snapshot**; do not copy active SQLite files without the backup API/WAL state.
- [x] **Step 4: Test wrong credentials, corruption, interruption, recovery snapshots, and runtime pause/resume;** current history/config remain readable after failures. The GTK dialog probe shows synthetic metadata/confirmation; a live click-through remains unverified because no safe key-injection tool is installed.
- [x] **Step 5: Run Rust gates and commit** with message `feat: restore encrypted clipboard history` plus Junie trailer.

### Task 20: Portable JSON and confirmed privacy deletion

**Files:** Create `src/backup/portable.rs` and `tests/backup_portable.rs`; modify IPC, daemon, CLI, GUI, and README.

**Interfaces:**
- Produce versioned `PortableHistory` JSON with stable IDs, Unicode text, timestamps, and pin state; cap files at 64 MiB/10,000 entries and individual text at the configured maximum. Import validates, deduplicates, and respects current limits.
- Plaintext export requires `clipboard export --path PATH --yes`; warn explicitly that contents are unencrypted. Never log/export automatically. Import uses `clipboard import --path PATH` and rejects symlinks/non-regular files.
- Produce `clipboard clear --all --yes` and typed IPC to delete history and only app-owned `backup-*.age` files after confirmation; never delete config or unrelated files. Explain logical deletion versus forensic erasure.

- [x] **Step 1: Add synthetic tests** for JSON confirmation/round-trip/dedupe/limits/malformed data, file permissions, confirmed history+backup deletion, and unrelated-file preservation.
- [x] **Step 2: Run portable-data tests red**; the initial target failed because the portable format/store APIs were absent. All fixtures use synthetic text and private paths.
- [x] **Step 3: Implement bounded JSON import/export and confirmed app-owned data deletion.** Do not touch unrelated files or promise SSD forensic erasure.
- [x] **Step 4: Verify warnings/output contain no clipboard data except explicit user-requested export;** test import/export and restore with synthetic content only.
- [x] **Step 5: Run full Rust quality gates and commit** with message `feat: add portable clipboard history controls` plus Junie trailer.

## Phase 5 plan: Quality, measurements, and Debian distribution

**Goal:** Finish resource/dependency review and produce an inspectable Debian package without installing it, enabling a service, or changing the desktop.

**Target limits:** Capture/release correctness first; record release daemon/UI RSS and PSS separately, cold/warm popup timings, search over 10,000 synthetic rows, cleanup/backup peak memory and runtime, and zero network use. `smem`, `cargo-audit`, Xvfb, and `cargo-deb` were not available during discovery; do not install them without approval. `dpkg-deb`, `dpkg-shlibdeps`, `desktop-file-validate`, and `systemd-analyze` are available.

### Task 21: Dependency/security inventory

**Files:** Create `docs/dependency-review.md`; modify `README.md` and `PROGRESS.md`.

**Interfaces:**
- Report every direct dependency/version, feature set, license, MSRV, purpose, and native runtime dependency from the committed lockfile; include the reviewed age PQ/scrypt, Secret Service, TOML, and Zstandard decisions.
- Run `cargo tree` and `cargo-audit` if installed. If `cargo-audit` remains unavailable, record it as an unfulfilled external advisory scan, not as a clean audit.

- [x] **Step 1: Add a lockfile-driven inventory test** ensuring every direct `Cargo.toml` dependency appears in `docs/dependency-review.md`.
- [x] **Step 2: Run the inventory test and inspect dependency tree/features** after drafting the review; `cargo tree -i tokio` confirms no Tokio package. Test-first deviation: no pre-document red run was performed.
- [x] **Step 3: Document MSRV/license/native dependencies, unused/deferred dependencies, and audit limitations;** do not install tools.
- [x] **Step 4: Run quality gates and commit** with message `docs: record dependency and security review` plus Junie trailer. `cargo-audit` is unavailable and not claimed as run.

### Task 22: Release resource and performance measurements

**Files:** Create `examples/release_resource_probe.rs` and `docs/performance.md`; update `README.md` with reproducible commands/results.

**Interfaces:**
- Use release binaries, temporary XDG directories, and a private X11 selection; never read the real clipboard. Capture `/proc/<pid>/smaps_rollup` RSS/PSS and CPU deltas for daemon idle, GUI idle/open, search, cleaning, and backup.
- Report cold/warm popup startup separately; retain the synthetic 10k FTS5 benchmark and add an end-to-end search result measurement. State sample size and host details; do not claim guarantees.

- [x] **Step 1: Add probe checks** for synthetic XDG roots, private selection name, bounded actions, and content-free metrics output. Test-first deviation: no pre-implementation red run was performed for Task 22.
- [x] **Step 2: Run release probes** for idle daemon/UI RSS/PSS, cold/warm startup, 10k search, clean, and encrypted backup.
- [x] **Step 3: Document raw measurements and limitations**; no process modified the user's clipboard/settings.
- [x] **Step 4: Run quality gates and commit** with message `docs: measure release resource usage` plus Junie trailer.

### Task 23: Build-only Debian packaging

**Files:** Add `packaging/debian/control`, `packaging/debian/rules`, `packaging/debian/changelog`, and `scripts/build-deb.sh`; modify unit/desktop metadata only as packaging requires.

**Interfaces:**
- Use the available `dpkg-deb`/`dpkg-shlibdeps` rather than installing `cargo-deb`; build into ignored `target/` only. Package `clipboard`, `clipboardd`, desktop entry, GTK-free user unit, and docs with resolved `Depends`.
- The package emitted on this verified Debian 13 Trixie host is Trixie-specific (`libglib2.0-0t64`, `libzstd1 >=1.5.5`); do not claim Debian 12 Bookworm compatibility without a Bookworm build/sysroot test.
- The Debian control/changelog maintainer address is a deliberate `example.invalid` placeholder; replace it with an authorized project maintainer before publishing.
- Package metadata must not enable the user service, create GNOME bindings, or purge XDG data. Preserve history on package removal.

- [x] **Step 1: Add packaging inspection tests** for package control fields, binary/desktop/service payload, dependencies, and absence of post-install enable/purge actions.
- [x] **Step 2: Build release binaries and run `dpkg-shlibdeps`** to determine exact native runtime dependencies. The host resolves Trixie `libglib2.0-0t64`/`libzstd1 >=1.5.5`.
- [x] **Step 3: Build a `.deb` with `dpkg-deb --build`** and inspect it with `dpkg-deb --field/--contents`; do not install it.
- [x] **Step 4: Run `desktop-file-validate` and systemd syntax checks;** the unit has no syntax error, and `systemd-analyze` reports expected missing installed `/usr/bin` paths plus the unrelated AnyDesk warning.
- [x] **Step 5: Run quality gates and commit** with message `build: add Debian package recipe` plus Junie trailer.

### Task 24: Final reproducible verification and handoff

**Files:** Update `README.md`, `ARCHITECTURE.md`, `PLANS.md`, and `PROGRESS.md`.

**Interfaces:**
- Run all four required Rust quality gates on a clean build configuration and repeat safe X11/GTK custom-selection probes. Verify package contents, GTK-free daemon linkage, preserved user data policy, and documented manual shortcut/service steps.
- Record remaining manual checks (real keyring setup/recovery export, restore GUI click-through, keyboard focus/global binding, login lifecycle, release RSS/PSS) without claiming daily-use readiness.

- [x] **Step 1: Review acceptance criteria and blockers** against current artifacts and actual test outputs. Re-measurement on Trixie showed the popup target is met; it also exposed nondeterministic passphrase-backup memory (age scrypt calibration, 32 MiB–1 GiB), fixed by pinning N = 2^18.
- [x] **Step 2: Run final tests, formatting, Clippy, release build, package inspection, and safe desktop probes.** All pass; the new keyboard acceptance probe aborted safely because the GNOME session was locked (no active window), so keyboard focus/restore remains a manual check.
- [x] **Step 3: Update handoff docs and commit** with message `docs: finalize project verification and handoff`.
- [x] **Step 4: Push only the completed commits to the configured remote;** no force-push.

**Remaining owner-run checks (not claimed):** run `gtk_keyboard_acceptance_probe` with the session unlocked; install the `.deb` (`sudo apt install ./target/debian-packages/linux-clipboard-manager_0.1.0-1_amd64.deb`) and verify upgrade/remove/purge preserve history as documented; enable the user unit and confirm login lifecycle; assign `Super+Shift+V` manually; click through settings save/pause and the backup restore dialog; exercise `clipboard backup setup` against the real Secret Service; replace the `example.invalid` maintainer before publishing; build and test on Bookworm before claiming it.