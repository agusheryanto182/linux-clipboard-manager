# Linux Clipboard Manager — Project Goals

## Purpose

Build a lightweight, reliable, native Rust clipboard-history utility for the current Debian desktop, initially GNOME on X11. It is for single-user, daily personal use: preserve useful text copied during a session, retrieve it quickly with a keyboard-first floating window, and maintain local history/backups without cloud services, telemetry, root privileges, or a web runtime.

## Principles and constraints

- Rust for the daemon, CLI, GUI, storage, and maintenance; Cargo build.
- Native GTK4/gtk4-rs UI; SQLite/rusqlite; X11/x11rb with XFixes for the initial target; systemd user service; Unix-domain IPC; clap, serde/TOML, tracing, and age/Zstandard only where justified.
- Debian GNU/Linux 12, GNOME 43 on X11, x86_64 is the first acceptance target. Prioritize that machine. Do not implement Wayland in the initial release; retain a small clipboard-backend boundary for a later separately validated backend.
- Offline at runtime: no telemetry, analytics, cloud sync, web server, or external network requests. No Electron, Tauri, WebView, JavaScript frontend, microservices, root requirement, or custom cryptography.
- Text-only clipboard content. Prefer the standard library and a simple, modular, mostly synchronous design. Do not add a large async runtime without demonstrated need. Avoid unsafe Rust; isolate and explain any that is unavoidable.
- Preserve existing user data on normal uninstall. Never use real clipboard contents in tests or diagnostics.

## Clipboard capture and ownership

- Monitor X11 `CLIPBOARD` through XFixes owner-change notifications. Do not monitor `PRIMARY` by default. Capture plain UTF-8 text only; ignore images, files, binary/unsupported targets, empty values, and items larger than the configured maximum (default 256 KiB) without truncating stored text.
- Preserve Unicode, line endings, whitespace, and source formatting. Deduplicate by content; on a digest match verify the full text. Re-copying an item moves it to the top without changing its pinned state.
- Use ICCCM selection requests for capture and restoration. Serve clipboard requests from the daemon so restored text remains owned after the GUI closes. Support bounded X11 `INCR` transfers (maximum 256 KiB, at most 8 concurrent transfers, 16 KiB chunks, 5-second inactivity and 30-second total timeout). Detect owner-generation changes, rapid successive changes, owner termination, malformed/incomplete property sequences, stale completions, and recover without blocking monitoring or misordering completed entries. Interoperate with existing clipboard managers without claiming `CLIPBOARD_MANAGER` or fighting for ownership.
- Respect sensitive hints and configurable application exclusions where detectable; never claim all secrets can be recognized. Never log clipboard contents.
- Display a clear recording/paused status. Provide pause and resume controls.

## History and interaction

- Persist entries in SQLite with stable identifiers and versioned migrations. Order by most recently copied; provide full-text, instant substring search, pinned and recent groups, preview, relative time, and full text for long entries.
- Provide pin/unpin, delete-one, copy/restore, clear-unpinned, and clear-all with explicit confirmation. Maintain original text even when the displayed preview is truncated.
- Default shortcut on the verified target is Super+Shift+V, which is currently unassigned in GNOME Shell/media-key and custom shortcut schemas. Super+V remains configurable but currently opens GNOME’s notification tray. The shortcut toggles a compact floating GTK4 window, focuses search, selects the first result, and supports Up/Down, Enter (restore then close), and Escape (close). Restore focus to the prior application where the desktop allows it; automatic paste is out of scope.
- The shortcut must be configurable and collisions rechecked at setup/runtime. Never silently replace an existing shortcut or modify desktop settings without explicit user approval. Use GNOME-native custom shortcut integration on the initial target; document manual setup.
- Use a dark Catppuccin Mocha GTK4 interface: compact search-first layout, pinned/recent scrollable results, selected-row highlight, pin/delete actions, full preview, shortcut hints, settings access, and recording indicator. Favor native widgets, restrained borders/shadows/rounded corners, minimal animation, and no dashboard. Avoid taskbar presence where GNOME/X11 permits.

## Settings

Persist and validate: global shortcut, automatic startup, recording state, max entry count, max item size, history storage budget, retention, cleaning toggle, automatic backup toggle/frequency/retention/budget/location, privacy controls, and theme. Defaults are 10,000 entries, 50 MiB primary-history target, 30 days, 256 KiB per item, automatic cleaning and deduplication enabled; image/file storage disabled. Backup defaults after secure setup: daily, 3 retained, 150 MiB target. Apply changes without daemon restart where practical.

## Storage, limits, and maintenance

- SQLite indexes and bounded/paged reads; use FTS5 trigram only after measuring and preserve substring behavior (including a deliberate fallback for short searches). Compare exact content after any hash match. Use transactions and `PRAGMA user_version` migrations.
- Enforce configured entry count, item-size, and logical UTF-8 text-byte budgets on every capture regardless of whether optional periodic automatic cleaning is enabled. The cleaning toggle controls scheduled expiration/reclamation, not hard quota enforcement. Report physical SQLite/WAL/SHM use separately as a measured target because SQLite overhead cannot be strictly capped. Protect pinned items from ordinary expiration/eviction, but never let them silently bypass the logical budget: report when pins prevent capture and provide a user resolution path.
- Distinguish logical text bytes from physical DB, WAL, SHM, config, backup, and temporary usage. Aim for 50 MiB history + 150 MiB encrypted backups = 200 MiB persistent storage; report measured use and do not claim a strict physical cap SQLite cannot guarantee.
- Clean expired unpinned entries, then oldest unpinned entries for count/storage limits; preserve pins; checkpoint/manage WAL; reclaim pages appropriately; clean only app-owned temporary files; rotate expired backups. Run on startup, periodically, after relevant limits, and on request. Provide dry-run, usage, and last-maintenance reporting. Do not VACUUM after every copy; maintenance must not block capture or the UI.

## Backup, restore, import, and export

- Automatic backups are disabled until secure unattended key access and portable recovery credentials are configured. Use an established age implementation and Zstandard compression (compress then encrypt), authenticate/decrypt/verify new output before rotating, and never implement cryptography. No plaintext key/passphrase in configuration or logs. Use the user’s system keyring/Secret Service where available; provide an explicit, passphrase-protected recovery-identity export/import so backups remain decryptable after reinstall or keyring loss when the user has retained that export and its passphrase. Otherwise require a secure manual passphrase workflow and do not claim unattended passphrase backups.
- Back up only changed persistent data, daily by default, keeping at most 3 backups and respecting a 150 MiB budget. Record the last successful backup; after startup, create one catch-up backup when an enabled schedule was missed while powered off and data changed (do not create one per missed day). Include history, pins, timestamps, configuration, schema and format versions, and integrity metadata. Use SQLite’s consistent online backup/snapshot mechanism (never copy an active DB while ignoring WAL). Avoid plaintext backup temp files; bound and clean any app-owned intermediates.
- Verify a new backup before rotation; never delete the last valid backup before its replacement is complete. Handle interruption and failure without stopping capture.
- List and validate local backups; verify format, integrity, compatibility, and credentials; confirm before replacement; preserve a recovery snapshot where possible; restore atomically with daemon coordination; leave existing data intact on failure; reload safely. Test corruption, wrong credentials, incompatibility, and interruption.
- Support JSON import/export, preserving text and metadata; validate and bound input; deduplicate imports; honor storage limits; warn before unencrypted export; never automatically export clipboard data.
- Explain that backups are local protection, not disk-failure protection; deleting a history row does not remove copies in prior backups. Do not promise forensic erasure on SSDs/filesystems.

## Privacy and security

- Restrict XDG config/data/state/runtime paths and IPC socket to the current user (normally directories `0700`, files/socket `0600`). No root in normal operation. Validate IPC peer/requests, cap messages, and avoid unbounded queues.
- Make the primary SQLite database’s encryption-at-rest status explicit; the initial design stores it locally unencrypted with restrictive permissions. Encrypt backups. Provide a confirmed option to delete history and all associated backups.
- Keep privacy controls usable while paused; use no clipboard text in logs, diagnostics, filenames, or error strings. Minimize retained copies in memory. Limit temporary snapshots. Deleting is logical, not guaranteed forensic erasure.

## Daemon, IPC, CLI, packaging

- Phase 1 includes the foundational headless user daemon lifecycle and a versioned, bounded Unix-socket IPC contract before GUI work. The daemon handles X11 monitoring/ownership, SQLite persistence, maintenance, backup scheduling, configuration, IPC, and single-instance lifecycle. It is independent of the GUI and starts only with the graphical user session. Use a systemd user service or justified desktop integration; stop/recover gracefully and never busy-wait.
- Use a user-owned Unix socket by default; bound and validate requests. Keep GTK initialization and linkage out of the resident daemon where practical. Prefer a single Cargo package with modular library and separate daemon/user-facing binaries only when this reduces resident GUI dependency/resource cost.
- CLI executable name is `clipboard` (verified absent from `PATH` and `/usr/bin` on the target): `show`, `status`, `pause`, `resume`, `search`, `clear`/`clear --all`, `clean`/`clean --dry-run`, `storage`, `backup`/`backup list`, `backup key-export`/`key-import`, `restore`, `export`, `import`, `config`, `doctor`, `version`; concise output, meaningful exit codes, confirmations for destructive actions, no content in diagnostics, and shell completion where practical.
- Package a native Debian release (cargo-deb or justified alternative) with GTK/runtime dependencies, metadata, desktop integration and systemd user service. Support clean install/upgrade/uninstall; preserve user history on normal uninstall; provide explicit purge. End users need no Rust toolchain.

## Initial machine assessment (verified 2026-12-14)

- Debian 12 Bookworm, Linux `6.12.95+deb12-amd64`, GNOME Shell `43.9`, X11 `DISPLAY=:1`, x86_64; Intel Core i5-10300H (4 cores/8 threads), 16 GiB RAM, NVMe storage.
- Rust/Cargo `1.94.1`; active systemd user manager and `graphical-session.target`; user manager exports the X11 session environment. GNOME Secret Service is active. `$XDG_RUNTIME_DIR` is user-owned mode `0700` on `tmpfs`.
- GTK runtime and development package are both installed: `libgtk-4-1` and `libgtk-4-dev` `4.8.3+ds-2+deb12u1` (`gtk4.pc` is available). This corrects the preliminary note that GTK development files were missing.
- XFixes server `5.0`; extension event and synthetic `INCR` selection prototypes passed. SQLite `3.40.1` has FTS5 trigram and `rusqlite` `0.39.0` passed FTS5, online-backup, and in-memory-serialization probes. `rusqlite` `0.40.x` was rejected because `libsqlite3-sys` uses unstable `cfg_select` on stable Rust `1.94.1`; `0.44.0` requires SQLite `3.45.3+`. `age` `0.12.1` and Zstandard `0.14.5` with system `libzstd` `1.5.4` passed synthetic round trips. gtk4-rs `0.11.5` with `v4_8` built and presented a registered native window with search focus.
- GNOME currently binds `<Super>v` and `<Super>m` to `toggle-message-tray`. The custom-keybinding schema exists. No shortcut was bound or changed. GTK emitted a non-fatal warning for an existing unrecognized `gtk-modules` key in the user’s GTK settings; that file was not modified.
- The local directory and provided GitHub repository were empty at discovery. Phase 1 Tasks 1–7 provide the versioned IPC protocol, headless daemon/socket lifecycle, status/stop/search/history CLI, XDG SQLite history and limits, bounded transfer state, and an XFixes/Mio backend wired to history/IPC. Phase 2 Tasks 8–10 provide the native GTK popup, asynchronous paged search, preview, restore/pin/delete/pause controls; injected desktop keyboard/focus restoration remain a manual follow-up. Phase 3 Tasks 11–14 provide validated private TOML settings, live settings IPC/CLI, a GTK settings panel, WM_CLASS exclusions, and manual desktop artifacts. Phase 4 Task 15 provides manual cleaning/dry-run and logical/physical storage reporting. Automatic maintenance scheduling, encrypted backup/restore, JSON import/export, real keyring setup, service enablement, and Debian packaging remain incomplete. Synthetic probes use private selections/temp XDG directories; no real clipboard was accessed.

## Performance and quality targets

These are measurable targets, not guarantees: idle daemon RAM below 30 MiB where practical; idle CPU approximately 0%; history 50 MiB, backups 150 MiB, combined persistent target 200 MiB; GUI opening below 200 ms where practical; search below 50 ms for 10,000 entries; zero runtime network. Measure release daemon/GUI RSS and PSS separately, cold/warm GUI startup, realistic search, backup and maintenance; prioritize correctness, reliability, and security over targets.

Required quality gates: `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `cargo build --release` (adapt to actual features/targets). Evaluate `cargo-audit` or equivalent. Automated tests use isolated temp directories and synthetic data; never access the user’s clipboard. Use Xvfb when available/practical; on this target Xvfb/xvfb-run are unavailable, so do not install them without approval and use a unique non-`CLIPBOARD` X11 selection for safe desktop probes. Include capture/Unicode/dedupe/order/search/pinning/restoration/INCR/timeouts/owner races/rapid changes/source death/malformed transfers/clipboard-manager compatibility/loop prevention/size and storage limits even with periodic cleaning disabled/retention/pinned protection/dry-run/migrations/persistence/backup & restore corruption and failure/key recovery/catch-up/import-export/daemon and IPC/single instance/permissions/concurrency/privacy. Use reproducible manual procedures for desktop-only behavior.

## Roadmap and milestone acceptance

### Phase 0 — Discovery and technical validation

Inspect actual host/repository, validate dependency candidates, prove core X11/GTK/SQLite/backup/keyring integration without real clipboard data or desktop changes, document source/commands/versions/results/limitations for prototypes, environment, architecture, trade-offs, risks, implementation milestones and acceptance. **Accept when:** environment facts are verified; XFixes notification/ownership and UTF-8/INCR prototype evidence is reproducible; GTK4 target compatibility and focus test is recorded; Super+Shift+V availability is checked without changing settings; executable naming is checked; systemd session facts, storage/backup/privacy plan, and open limitations are explicit. Do not implement product features until Phase 0 design is approved.

### Phase 1 — Core clipboard engine

Build Cargo foundation, daemon lifecycle, versioned/bounded Unix IPC, config/schema migrations, X11 backend, SQLite history/dedup/order/search/entry-size and storage limits, and synthetic unit/integration tests. **Accept when:** daemon restart/single-instance and IPC contract pass before GUI exists; Unicode/multiline capture, CLIPBOARD-only events, ownership/INCR/timeouts/races/source death/clipboard-manager compatibility, duplicate/pin semantics, bounded queries/search, count/size/storage enforcement (even with periodic cleaning disabled), persistence, and migrations pass on this target.

### Phase 2 — Native GUI

Create the GTK4 floating window, search and pinned/recent result models, keyboard navigation, full preview, restore, pin/delete and Catppuccin styling. **Accept when:** target-session manual tests show visible/focused search, correct keyboard flow, restore survives window close, preview preserves full content, and GUI remains responsive on a 10,000-entry synthetic database.

### Phase 3 — Desktop integration

Add GNOME custom shortcut setup/documentation, CLI, startup, pause/resume, exclusions/status, and settings. **Accept when:** systemd user login/logout/restart tests pass; Super+Shift+V opens/closes the popup when manually assigned and no existing shortcut is changed; permissions/peer validation, daemon independence from GUI, and no-root behavior are verified.

### Phase 4 — Maintenance and backup

Add optional automatic/manual cleaning, dry-run/reporting, SQLite WAL/page maintenance, age+Zstandard backups, keyring setup/recovery export and import/manual fallback, rotation, catch-up scheduling, atomic validated restore, JSON import/export and privacy deletion. **Accept when:** mandatory quotas still apply when scheduled cleaning is disabled; limits and pins behave correctly; snapshots include active WAL state; encrypted backup verifies, rotates safely, and restores after reinstall using retained recovery credentials; missed schedules catch up once; wrong keys/corruption/interruption preserve existing data; no secret/plaintext is logged or left in a backup artifact.

### Phase 5 — Quality and distribution

Complete tests, failure recovery, desktop manual checks, security/dependency review, resource measurement, docs, Debian packaging and lifecycle. **Accept when:** required gates pass; release behavior and resource numbers are documented; install/upgrade/uninstall/purge work on Debian 12; no critical target-desktop bug remains.

## Definition of daily-use readiness

Text changes are captured reliably and persist across reboot; shortcut, search, keyboard navigation and restore work; pins and automatic cleaning respect bounded storage; encrypted backup/rotation/restore and privacy controls work; login startup is reliable; resources are measured; Debian install/upgrade/uninstall are clean; all required checks pass; and no critical known bug remains on GNOME/X11 Debian 12.

## Out of scope

Image/file clipboard history, OCR, AI, cloud/cross-device sync, accounts, web dashboard, browser extension, rich-text editing, cross-platform support beyond Linux, automatic paste, and unrelated productivity features. Wayland is explicitly deferred beyond the initial target release.