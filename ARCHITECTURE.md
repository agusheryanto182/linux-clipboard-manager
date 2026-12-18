# Architecture and Technical Assessment

## Target and verified environment

The currently verified development machine is Debian GNU/Linux 13 Trixie, kernel `6.12.121+deb13-amd64`, GNOME Shell `48.7` on X11, x86_64, Intel Core i5-10300H (4 cores/8 threads), 16 GiB RAM, NVMe storage. Rust/Cargo are `1.94.1`. The systemd user manager and `graphical-session.target` are active with the X11 session environment exported. GNOME Secret Service is running. `$XDG_RUNTIME_DIR` is user-owned mode `0700` on `tmpfs`. Debian 12 Bookworm compatibility has not been validated; the package built here is Trixie-targeted.

GTK4 runtime/development packages are `4.18.6`; system SQLite is `3.46.1` with FTS5; XFixes is `5.0`; system Zstandard is `1.5.7`. `clipboard`, `Xvfb`, `xvfb-run`, `smem`, `cargo-audit`, and `cargo-deb` are unavailable; `/usr/bin/clipboard` is absent. `dpkg-deb`, `dpkg-shlibdeps`, and `desktop-file-validate` are available. `xclip` is installed but was not used. No package was installed and no desktop setting/service/real clipboard selection was changed.

## Validated candidates

| Component | Candidate | Evidence and remaining work |
|---|---|---|
| X11 clipboard | `x11rb` 0.14.0 + XFixes | Phase 0 proved a synthetic same-client transfer; Task 6/7 examples also prove 128 KiB `INCR` capture/restore between separate clients on private selections, including persistence/search/restore through the daemon. No real `CLIPBOARD` or installed application was tested. |
| Event loop | `mio` 1.2.6 (`os-poll`, `os-ext`) | Official `x11rb` docs expose `RustConnection::stream()` for event-loop readiness; `mio` is a low-level MIT poller (Rust 1.71 MSRV), not an async runtime. The waker test and daemon custom-selection integration pass; real application/clipboard-manager interoperability remains to test. |
| Native UI | GTK4 / gtk4-rs 0.11.5, feature `v4_8` | Registered native undecorated window became visible and `SearchEntry` focus reached its `GtkText` child. Window-manager `is_active` varied between runs; reliable activation, placement, focus restoration, shortcut activation, and theme remain to test. |
| Database | system SQLite 3.40.1 + `rusqlite` 0.39.0 | FTS5 trigram query, online backup to an in-memory connection, and snapshot serialization passed. `rusqlite` 0.40.x requires unstable `cfg_select` on stable Rust 1.94.1; 0.44.0 requires SQLite 3.45.3+. Verify substring/Unicode semantics and audit the optional serialization feature before product use. |
| Compression/encryption | `zstd` 0.14.5 (system libzstd 1.5.4) + `age` 0.12.1 | Synthetic round trips passed; an incorrect age identity was rejected. Verify streaming, recovery-key export/import, corruption, interruption, licenses, and advisories. |
| Keyring | GNOME Secret Service; Rust `keyring` candidate | Service is active. No entry was accessed; implementation and isolated CRUD/locked-keyring tests remain. |
| CLI/config/logging | `clap`, `serde`, `toml` 1.2.3; `tracing` candidate | TOML 1.2.3 is MIT/Apache-2.0 with Rust 1.85 MSRV; its XDG settings store validates known fields, rejects unsafe files, and writes atomically with `0600` mode. `tracing` remains deferred until daemon diagnostics need it. |
| IPC | standard-library Unix domain sockets, bounded length-prefixed JSON | No async runtime. Phase 1 defines the stable contract before UI work. |
| Service | systemd user service | The live graphical session exports X11 variables. Unit startup/restart is not yet tested and no unit has been enabled. |

The reproducible source, exact direct dependency versions/lockfile, commands, observed output, and limitations for these probes live in `prototypes/phase0/`. A GTK warning reported an existing unknown `gtk-modules` key in the user's GTK settings; that file was not modified.

## Process boundaries

Use one Cargo package, a shared Rust library, and two binaries:

- `clipboardd`: resident user daemon with no GTK linkage. It owns the X11 selection, history/database, maintenance, backup scheduling, config, and Unix socket.
- `clipboard`: CLI and GTK UI; initialize GTK only for UI commands. GNOME custom shortcut `clipboard toggle` activates/toggles a registered GTK application. The GUI process exits with the popup; the daemon remains the clipboard owner. CLI and GUI operations use the same versioned IPC.

The current GNOME binding for `<Super>v` and `<Super>m` is the notification tray. Read-only inspection found `<Super><Shift>v` unused by GNOME Shell and all 11 configured GNOME custom bindings, so it is the target default. This is not a guarantee for other users: recheck bindings and present a collision warning. Never write dconf or replace a desktop binding without explicit user approval; installation/setup instructions remain manual.

For UI search, `GuiWorker` uses one background thread, a `Mutex`/`Condvar` latest-query mailbox, and one result slot; fast typing replaces the pending query, and generation IDs discard stale replies. The GTK thread polls that slot at 25 ms only while the popup is open and performs no socket I/O. Empty search requests a page; nonempty search requests FTS5; both are bounded to 100 summaries with 512-byte previews. A release search over 10,000 synthetic rows returned 20 results in 10,877 µs on this host (one measurement, not a guarantee).

Settings live at `$XDG_CONFIG_HOME/clipboard/config.toml` (fallback `$HOME/.config/clipboard/config.toml`) in a `0700` app directory and `0600` file. Missing settings return defaults without creating a file; unknown/corrupt or unsafe files are rejected and preserved. Writes use a private same-directory temporary file, fsync, atomic rename, and directory fsync. Automatic startup defaults off and automatic backup stays off until secure key setup; the program does not write GNOME shortcut settings or enable services.

Phase 4 Task 15 adds manual expiration/quota cleaning and `clipboard storage`. Dry-run performs only reads and reports projected logical bytes; live cleaning deletes expired unpinned entries, then oldest unpinned rows needed for count/byte limits. Pinned-only overage is reported without eviction. Logical text size and measured DB/WAL/SHM bytes are separate; a passive checkpoint occurs only after actual deletions. Periodic scheduling, full vacuum/reclamation policy, and backups remain future work.

## Phase 1 IPC contract and daemon lifecycle

- Daemon runtime socket: `$XDG_RUNTIME_DIR/clipboard/daemon.sock`; do not fall back to a world-accessible `/tmp` location when `XDG_RUNTIME_DIR` is absent.
- Create/validate a user-owned `0700` runtime subdirectory; set socket permissions to `0600`; use `umask 0077`. Reject symlink/non-socket/stale-path ambiguity rather than unlinking an active endpoint.
- One request/response per connection; 4-byte big-endian frame length, JSON body, protocol version `1`, hard maximum frame `2 MiB` (a worst-case JSON-escaped 256 KiB text item plus metadata), at most four concurrent clients. The initial server handles one request at a time with a 2-second I/O timeout; X11/storage workers remain independent. Bound query lengths, pages, and response counts separately. No clipboard text in logs.
- Begin with `Ping`, `Status`, and `Shutdown`; shutdown replies before closing the listener and removes only its original socket inode. Add typed commands compatibly. Reject zero/oversized frames, malformed JSON, unknown protocol versions, invalid enum values, and truncated reads with concise non-sensitive errors.
- A live socket must not be unlinked on second-instance startup. Probe it and fail clearly; only remove a verified stale socket owned by this user. Graceful shutdown removes the owned endpoint; stale cleanup on next start is safe.
- The systemd user unit is ordered after `graphical-session.target`, runs without root, uses the user journal, and calls `clipboard daemon stop` through `ExecStop` for orderly shutdown. It is packaged but not enabled by development tasks without explicit user action.

## X11 clipboard backend

Watch XFixes owner changes for the X11 `CLIPBOARD` selection only. Do not claim `CLIPBOARD_MANAGER`; never monitor `PRIMARY` by default. Request `UTF8_STRING` and a documented text fallback; accept only format-8 text, reject empty/binary/unsupported/oversized results, and preserve complete UTF-8/multiline text.

One X11 event-loop thread exclusively owns the `RustConnection` and serializes XFixes, selection requests, property notifications, inbound conversion, restored clipboard ownership, and outbound `SelectionRequest`/`INCR`. Use `mio::Poll` with `RustConnection::stream().as_raw_fd()` and a `mio::Waker` from the bounded control channel; set the poll timeout to the next transfer deadline so timeouts are event-driven. Drain `poll_for_event()` before blocking and after readiness to avoid x11rb's documented internal-buffer race. Keep SQLite and compression off the event path; no X11 client-message wake window or timer thread is needed.

Transfer limits: 256 KiB payload, eight active transfers, 16 KiB chunks, 5-second inactivity timeout, 30-second hard deadline. Associate each capture with owner/generation/timestamp; recheck ownership and prevent stale completed transfers from reordering newer entries. Cancel malformed, incomplete, timed-out, superseded, or source-terminated transfers and continue monitoring. Record/report overload or drops; do not hold unbounded payloads. Deduplicate after a complete transfer, verify actual text after a digest match, and ignore self-owned changes. Existing clipboard managers must not cause ownership fights or self-capture loops; manually test common managers.

X11 provides no universal reliable sensitive-content hint or secure per-app exclusion identity. Treat app identity as best effort, and expose pause/status controls. Primary SQLite content is not encrypted at rest; use restrictive user-only permissions and say so explicitly.

## History, quotas, maintenance

SQLite tables use stable entry IDs, content text, wall-clock timestamps, a monotonic `copy_order`, pin state, and a digest candidate; verify full text on digest match. `copy_order` moves a re-copied item to the top even if the system clock moves backwards; preserve the observed timestamp separately. Use transactions, `PRAGMA user_version` migrations, a recency/pin index and FTS5 trigram only after measuring. FTS5 search must preserve substring behavior; use a deliberate fallback for queries with fewer than three Unicode characters. Search and history reads are paged/bounded; full text is requested only for the selected item.

Defaults: 10,000 rows, 256 KiB per item, 30 days of unpinned retention, a 50 MiB logical UTF-8 text-byte quota, and a 50 MiB measured physical-history target; automatic scheduled cleaning is on. Mandatory per-capture count and logical-byte enforcement remains active even when optional periodic cleaning is off. Pinned items are protected from normal expiration/eviction but cannot silently exceed the logical budget; report and reject new capture if pins block capacity. Report logical text bytes separately from actual database/WAL/SHM sizes. Treat physical use as a measured target because SQLite overhead cannot be strictly capped. Checkpoint/reclaim deliberately; never VACUUM on each copy.

## Backup, restore, recovery

Use SQLite's online backup API to a bounded in-memory snapshot, serialize under an audited `rusqlite` version/feature, compress with Zstandard, and stream authenticated age encryption to an app-owned partial output. Do not leave an unencrypted disk snapshot. Verify the encrypted artifact (decrypt/decompress/schema/integrity) before fsync/atomic rename or rotating; keep the last valid backup on every failure. Measure snapshot peak memory.

Automatic backups remain off until a key is securely retrievable from Secret Service and the user has configured and verified a passphrase-protected recovery-identity export. Store no secrets in TOML/logs. Provide recovery-key import on a new install; a user retaining the recovery file and passphrase can decrypt after keyring loss or Debian reinstall. If keyring unavailable/locked, skip unattended backup and report; never silently store an unencrypted key. Daily schedule, one startup catch-up after missed power-off interval when data changed, three retained backups, 150 MiB budget. Restore requires confirmation and validation, pauses daemon writes, preserves a recovery snapshot where possible, and only atomically replaces after complete validation. JSON export is plaintext and requires warning/confirmation.

## Repository layout

```text
Cargo.toml, Cargo.lock, GOALS.md, README.md, AGENTS.md
ARCHITECTURE.md, PLANS.md, PROGRESS.md
src/lib.rs, src/bin/clipboard.rs, src/bin/clipboardd.rs
src/{clipboard,config,history,storage,maintenance,backup,privacy,ipc,gui,cli}/
tests/ (unit/integration using synthetic data)
prototypes/phase0/ (reproducible, non-product technology probes)
packaging/ (systemd user unit, desktop metadata, Debian package)
```

## Acceptance and open tests

- Phase 1: Cargo foundation, daemon lifecycle, versioned/bounded IPC, migrations/history, quotas, X11 event ownership/capture, INCR bounds/timeouts/races, safe tests, and CLI status operate on GNOME/X11.
- Phase 2: search-first GTK popup, full preview, keyboard navigation, pin/delete/restore, focus behavior, and Catppuccin styling are manually verified.
- Phase 3: manual GNOME custom binding, login lifecycle, settings and privacy controls work without changing existing shortcuts.
- Phase 4: optional cleaning, mandatory quotas, key setup/recovery export/import, catch-up schedule, rotation, atomic restore, JSON import/export, and deletion pass failure tests.
- Phase 5: required Rust quality gates, dependency audit, resources, Debian packaging, upgrade/uninstall/purge are verified.

Xvfb/xvfb-run and `cargo-audit` are not installed; do not install without approval. Use the retained synthetic probe and pure state-machine tests; desktop-only interoperability is a documented manual test. Do not access or modify the real clipboard in automated tests.