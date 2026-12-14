# Linux Clipboard Manager: Phase 0 Design

**Status:** Approved in principle by the user with the refinements recorded below; Phase 1 may begin after the requested repository documentation and task plan are updated.

## Intent

Build the requested private, text-only clipboard history utility for the actual machine first: Debian 12, GNOME 43, X11. The immediate Phase 0 goal is to establish which integrations work here, separate demonstrated results from open questions, and give later implementation tasks a stable, testable architecture.

## Goals

- Capture only X11 `CLIPBOARD` text, event-driven through XFixes; serve restored clipboard data independently of GUI lifetime.
- Provide a GTK4 search-first popup and keyboard workflow, a small user daemon, local SQLite history, bounded Unix-socket IPC, CLI, maintenance, and encrypted local backups.
- Remain local/offline, rootless, low-overhead, privacy-forward, and explicit about desktop limits.
- Complete initial support on GNOME/X11. Wayland is not in the initial release.

## Non-goals

No images/files, auto-paste, OCR/AI, network/cloud, web UI, Electron/Tauri/WebView, root service, arbitrary-compositor support, or automatic reconfiguration of GNOME shortcuts. The user approved the project direction and requested that Phase 1 begin incrementally after these design refinements are recorded.

## Verified environment and prototype evidence

The host is Debian 12 Bookworm, kernel `6.12.95+deb12-amd64`, x86_64, GNOME Shell `43.9` on X11 (`DISPLAY=:1`), Intel i5-10300H (4c/8t), 16 GiB RAM, NVMe storage, Rust/Cargo `1.94.1`. The systemd user manager and `graphical-session.target` are active with the X11 environment exported. GNOME Secret Service is running. `$XDG_RUNTIME_DIR` is mode `0700` on `tmpfs`.

GTK4 development files are installed, despite the preliminary inventory saying otherwise: `libgtk-4-dev`/`libgtk-4-1` are `4.8.3+ds-2+deb12u1`; `gtk4.pc` is under `/usr/lib/x86_64-linux-gnu/pkgconfig`. The user’s report is superseded by this live package check. A non-fatal GTK warning notes an existing unknown `gtk-modules` setting; it was not changed.

Throwaway prototypes (all synthetic content, no real `CLIPBOARD` or keyring entry access) established:

- XFixes server 5.0 sent an owner-change notification for a private synthetic selection. `x11rb` 0.14.0 requested/served a 128 KiB selection through `INCR`, with exact byte-for-byte result.
- GTK `gtk4` 0.11.5 with `v4_8` built against GTK 4.8 and presented a registered, undecorated `ApplicationWindow`; it became visible and the focused descendant was `GtkText` in `SearchEntry`. Window-manager `is_active` varied between runs, so reliable activation from a GNOME custom shortcut is not yet demonstrated.
- System SQLite 3.40.1 had FTS5 trigram enabled. `rusqlite` 0.39.0 executed an FTS5 query, online-backed up to an in-memory connection, and serialized the snapshot. `rusqlite` 0.40.x fails on unstable `cfg_select` with stable Rust 1.94.1; 0.44.0 requires SQLite 3.45.3+.
- `age` 0.12.1 encrypted/decrypted synthetic bytes and rejected a wrong identity. `zstd` 0.14.5 using system `libzstd` 1.5.4 compressed/decompressed the same synthetic payload.
- These are library/protocol proofs, not app-level interoperability tests. Phase 1’s `x11_custom_selection_probe` now verifies 128 KiB inbound capture and outbound restore through `INCR` between separate clients on `_JUNIE_TEST_CLIPBOARD`; it does not use a real clipboard or installed application. Shortcut binding, keyring item, daemon integration, common-app/clipboard-manager interoperability, reliable window activation/placement, prior-application focus restoration, GTK theme, and resource targets remain unvalidated. Preserve both probe sources, exact dependencies/lockfiles, commands, results, and limitations in `prototypes/phase0/README.md` and `examples/x11_custom_selection_probe.rs`.

The supplied GitHub repository and local working directory were empty. The reproducible synthetic probe will be retained under `prototypes/phase0/`; it is evidence, not product code. `Xvfb`/`xvfb-run` and `cargo-audit` are unavailable on this host; no packages were installed. `xclip` is installed but was not used because it defaults to a real selection unless carefully redirected. The `clipboard` executable name is currently unused on `PATH` and `/usr/bin`.

## Approaches considered

1. **GNOME/X11 first (selected).** Use `x11rb`+XFixes for server-driven `CLIPBOARD` owner notifications and ICCCM selection requests; use GTK4 for the popup, then add no other display backend in the initial release. This follows the explicit target priority and has direct evidence on the machine.
2. **GTK/GDK clipboard abstraction first.** Smaller apparent API surface, but it does not establish unrestricted, reliable background ownership-change events on this X11 target and obscures the event/ownership protocol the daemon must serve. Defer unless a measured benefit emerges.
3. **External clipboard command polling.** Less protocol code, but requires process polling, has source-lifetime/large-transfer gaps, increases idle work, and is not the selected event-driven design. Reject for the initial release.

The selected scope is GNOME/X11 only. This deliberately does not promise Wayland compatibility or generic Linux shortcut behavior.

## Proposed technology choices

| Area | Proposal and evidence | Gate before product use |
|---|---|---|
| X11 | `x11rb` 0.14.0, XFixes extension, ICCCM selection requests and `INCR`; Rust prototype passed on XFixes 5.0. | Cross-client tests for UTF-8, unavailable targets, owner death, `SelectionClear`, and `INCR`; feature/dependency audit. |
| GUI | GTK4/gtk4-rs 0.11.5 with GTK `v4_8`, matching installed GTK 4.8.3; registered app window and focused search passed. | Test keyboard navigation, modality/placement, prior-focus restoration and startup latency on GNOME. |
| Database | System SQLite 3.40.1 + `rusqlite` 0.39.0; FTS5 trigram, `backup`, and in-memory `serialize` APIs passed in a synthetic probe. `0.40.x` uses unstable `cfg_select` on stable Rust 1.94.1; `0.44.0` requires newer SQLite. | Validate substring semantics for Unicode/punctuation/1–2 character queries; audit optional serialization API and system SQLite feature/version requirements. |
| Backups | `age` 0.12.1 and `zstd` 0.14.5 with system `libzstd` 1.5.4; round trips and wrong-identity rejection passed. | Cargo security/dependency audit, streaming format design, interrupted-file verification and keyring onboarding. Prefer 0.12.1 over the newly released 0.13.0 until the latter has had independent review. |
| Secret storage | GNOME Secret Service via user session; daemon/service observed, but no secret was read/written. `keyring` is a candidate, not yet integration-tested. | Test safe key setup, locked/unavailable service behavior, deletion, and unattended-backup gating in an isolated test keyring. |
| CLI/config/IPC | `clap`, `serde`+TOML, standard-library `UnixListener`/channels, XDG paths. | Add only needed crates; bound/validate every request and test same-UID filesystem permissions. No async runtime proposed. |
| Service | systemd **user** unit ordered after graphical session; current user manager exports X11 variables. | Test login/logout/restart and preserve user data on package removal. |

Versions above are validated candidates, not a dependency lock policy. Review maintenance, advisories, licenses, and transitive size before pinning product dependencies.

## Clipboard integration and ownership strategy

The daemon owns the X11 integration. Subscribe to XFixes `SetSelectionOwner` changes on the root for `CLIPBOARD` only; ignore changes made by the daemon itself. Request a supported text target (`UTF8_STRING`, with a documented fallback) using ICCCM conversion; accept only format-8 text within the configured maximum; reject empty, non-text, invalid/unsupported, and oversized payloads. Treat source window/application identity as best-effort metadata for exclusions, not a security guarantee.

The X11 event owner also serves selection requests for restored history. Bound every transfer to 256 KiB, at most eight active transfers, 16 KiB chunks, a 5-second inactivity timeout, and a 30-second hard deadline. Track owner/generation and server timestamps; on rapid owner changes, prevent stale completions from reordering history, discard incomplete/malformed transfers, and re-check the owner before accepting data. Treat owner termination as cancellation; recover and continue monitoring. Do not claim `CLIPBOARD_MANAGER`; deduplicate reasserted/copied content and never fight for ownership with existing managers. Keep clipboard ownership in the daemon, not the popup process. The synthetic same-client `INCR` probe demonstrates the API path but does not prove interoperability with external applications or clipboard managers.

Store and deduplicate only after the capture is complete; on a digest match compare actual text. Track the daemon’s own selection ownership to prevent restore loops. Do not read `PRIMARY`. Do not log text. X11 does not provide universal reliable secret hints; exclusions and pause controls are user safeguards, not secret detection.

## Global shortcut and native GUI

Default to `<Super><Shift>v` on the inspected session: it is absent from GNOME Shell bindings and the 11 configured GNOME custom bindings. `<Super>v` and `<Super>m` are currently assigned to GNOME’s notification tray. Re-check at setup/runtime because another host/session can differ; never silently replace an existing binding or write dconf. Document a GNOME custom shortcut invoking `clipboard toggle`; adding it remains a deliberate user action. No shortcut was bound or changed during Phase 0.

Use a registered GTK4 application/window with `SearchEntry`; target GNOME/X11 focus and a compact, undecorated floating surface. GTK can present and focus the search field on this host. Let the window manager/compositor decide placement; do not use unsupported positioning hacks. Implement result selection/keyboard flow and best-effort focus restoration in the GUI milestone, with target-machine manual verification. Keep GTK initialization and libraries out of the resident daemon binary.

## Proposed architecture and repository layout

One Cargo package with a shared library and two binaries: `clipboardd` (resident daemon; no GTK linkage) and `clipboard` (CLI plus GTK UI, initializes GTK only for UI commands). GNOME’s custom shortcut invokes `clipboard toggle`; the registered GTK application toggles its window and uses daemon IPC for history/restore. The GTK process exits when its popup closes; the daemon continues owning the selection. CLI commands and the GTK window use the same bounded socket protocol. Phase 1 must establish this daemon lifecycle and IPC contract before GUI features, so the GUI never depends on a later architectural refactor. Keep modules focused and avoid a workspace until an actual boundary requires it.

```text
Cargo.toml / Cargo.lock
GOALS.md  README.md  AGENTS.md  ARCHITECTURE.md  PLANS.md  PROGRESS.md
src/lib.rs
src/bin/clipboard.rs       # clap CLI + GTK window
src/bin/clipboardd.rs      # X11 owner/monitor, history, service lifecycle
src/{clipboard,config,history,storage,maintenance,backup,privacy,ipc,gui,cli}/
tests/                     # synthetic integration and failure cases
packaging/                 # systemd user unit, desktop metadata, Debian packaging
```

Conceptual boundaries:

- **X11 event/ownership loop:** a dedicated thread exclusively owns its `x11rb` connection and serializes all X11 selection operations, including XFixes, incoming text conversion, serving `SelectionRequest`, `INCR`, and owner changes. Use `mio` 1.2.6 (`os-poll`, `os-ext`) to poll `RustConnection::stream().as_raw_fd()`, wake from a bounded IPC command channel through `mio::Waker`, and wait only until the nearest transfer deadline. Drain `poll_for_event()` before blocking and after readiness, following x11rb’s documented internal-buffer guidance. This adds a small low-level poller, not an async runtime, while avoiding a second X11 wake connection and timer thread. Keep clipboard parsing and SQLite work off the X11 event path.
- **History/storage worker:** one SQLite connection owner performs transactions, migrations, deduplication, FTS, storage limits and paged queries. Use bounded channels; cap every text and IPC message. Capture overload must be observable, not silently unbounded.
- **IPC/controller:** Unix socket under `$XDG_RUNTIME_DIR/clipboard`, directory/socket user-only, bounded request/response sizes, same-user access checks, validated command schemas. The `clipboard` CLI and GTK process use this channel; GUI lifetime never owns clipboard data. `clipboard toggle` activates the GTK app, while CLI commands request daemon operations directly.
- **Maintenance/backup:** scheduled worker uses SQLite online backup into an in-memory snapshot, serializes that snapshot, then streams Zstandard compression into age encryption. Verify complete output before atomic promotion/rotation; do not create an unencrypted disk snapshot. Treat memory use as bounded by measured DB size. If SQLite serialization cannot pass dependency/security review, stop and choose a private `0700` XDG runtime temporary snapshot with strict cleanup rather than an unsafe/custom SQLite path.
- **Filesystem/config:** XDG config/data/state/runtime paths; `0700` directories, `0600` data/socket, user-only `umask`. Primary SQLite DB is not encrypted at rest; say so clearly. Use tracing with content/key redaction and journal output.

## Storage and maintenance design

Keep text and metadata in a normalized SQLite table keyed by stable integer id; indexes cover recency/pins and digest. FTS5 trigram is a measured candidate for substring queries of at least three Unicode characters; short queries require a bounded fallback. Preserve full text in the source row. Update FTS and history in one transaction.

Enforce 256 KiB per entry, 10,000-row maximum, and the 50 MiB history target at every capture even if optional periodic cleaning is disabled. The cleaning switch controls scheduled expiration, checkpoint/reclamation, and other optional maintenance, not mandatory count/size enforcement. Protect pinned items from ordinary expiration/eviction; if pinned data itself blocks the budget, report and reject a new capture rather than silently exceed the configured target. Compute/report both text bytes and actual DB/WAL/SHM sizes. Checkpoint WAL deliberately and reclaim pages on scheduled/manual maintenance, not per clipboard event. Use dry-run output and last-run timestamp.

## Backup, restore, and privacy design

Unattended encrypted backup remains disabled until keyring setup and recovery-key portability are configured. The configured Secret Service stores only a generated age identity; no secret is written to TOML or logs. Require an explicit passphrase-protected recovery-identity export and verify its import/decryption path so a user retaining the recovery file and passphrase can restore after reinstall or keyring loss. Never claim recovery without those credentials. If keyring access is unavailable/locked, report and skip automatic backup; manual passphrase backup is explicit and never advertised as unattended. Use age authenticated encryption and Zstandard; age metadata, manifest, config, SQLite schema/version and rows are inside the encrypted stream.

Create a transactionally consistent SQLite snapshot through the backup API into memory; serialize and stream `snapshot -> Zstandard -> age -> bounded temporary output`. Verify by decrypting/decompressing and validating the new artifact before fsync/atomic rename and before rotation. Keep at most three valid backups under 150 MiB; do not delete the last valid artifact until the replacement verifies. Record successful backup time and data-change state. On startup, if backups are enabled and a schedule was missed while powered off, run one catch-up backup when data changed rather than one for each missed interval. On failure, leave old backup and running capture intact and remove only app-owned partial output.

Restore requires explicit confirmation, encrypted-format and DB integrity/schema validation, and a recovery snapshot where space permits. Pause capture/IPC writes, validate the candidate fully before replacing the active DB, coordinate WAL/checkpoint/connections, atomically promote and reopen; on any error preserve the original DB and resume. JSON export warns that it is plaintext; import is bounded, validated, deduplicated and subject to existing limits. “Delete all” confirms and removes history plus app-owned backups; document backup semantics and no forensic-erasure guarantee.

## Risks and mitigations

1. **GNOME shortcut collision:** live `Super+V` is the notification tray. Never overwrite silently; explain user-controlled custom binding and keep an alternate shortcut.
2. **X11 selection interoperability:** only a synthetic selection has been tested. Add two-client UTF8/STRING, owner-death, unsupported-target and bidirectional INCR tests; manual-check common source applications.
3. **Clipboard lifetime/races:** owner can disappear or change between event and request. Bound transfer time/bytes, associate events with owner/timestamp, store only completed text, and recover without blocking the loop.
4. **Snapshot memory/feature safety:** in-memory backup serialization removes plaintext disk snapshots but can temporarily consume DB-sized RAM. Measure peak RSS and audit the exact rusqlite feature/version; fallback only to owner-only runtime tmpfs with guaranteed cleanup.
5. **Secret Service unavailable/locked:** never fall back to plaintext key; keep auto backup disabled, notify without blocking capture, offer explicit manual passphrase flow.
6. **X11 privacy limits:** no universal secure clipboard hint or all-app exclusion signal. Present recording state and pause control; describe limits honestly.
7. **GTK focus/restore/placement:** presentation and search focus pass, but previous-app focus restore and GNOME shortcut activation are untested. Keep them target-manual acceptance criteria, no compositor bypass.
8. **Database physical limits:** indexes, WAL and FTS add bytes beyond text. Measure actual files, use a soft/observable cap, and protect pins with an explicit over-budget state.
9. **GTK configuration warning:** existing user GTK settings contain an unknown key. Do not modify user settings; ensure the application is unaffected and report only if relevant.

## Phase 0 acceptance and next milestones

Phase 0 acceptance is documented: host facts and synthetic tests are recorded; no user clipboard/keyring item or desktop setting was touched; `<Super><Shift>v` is available on this session and proposed as the default; command-name collision was checked; core candidates/limitations and reproducible probe artifacts are recorded; and `PLANS.md` defines independently verifiable tasks. The user approved the project direction with the listed refinements and asked to proceed with Phase 1 after updating `GOALS.md`, `ARCHITECTURE.md`, `PLANS.md`, and `PROGRESS.md`.

Milestones and detailed acceptance are in `GOALS.md`: Phase 1 includes Cargo foundation, headless daemon lifecycle, minimal versioned/bounded Unix IPC, and the core history/clipboard engine; Phase 2 is the GTK GUI; Phase 3 completes desktop shortcut/settings/startup integration; Phase 4 adds maintenance, portable encrypted backup/recovery, catch-up, restore/import/export/privacy; Phase 5 completes quality, resource measurement, and Debian packaging. Each milestone must pass its listed gates before the next begins.

## Reference material

- `x11rb` 0.14.0: https://docs.rs/x11rb/0.14.0/x11rb/
- XFixes protocol: https://www.x.org/releases/X11R7.7/doc/fixesproto/fixesproto.txt
- X11 ICCCM selection protocol: https://www.x.org/releases/current/doc/xorg-docs/icccm/icccm.html
- GNOME shortcut help: https://help.gnome.org/users/gnome-help/stable/keyboard-shortcuts-set.html.en
- GTK4 and gtk4-rs: https://docs.gtk.org/gtk4/ and https://docs.rs/gtk4/0.11.5/gtk4/
- SQLite FTS5 and online backup: https://www.sqlite.org/fts5.html and https://www.sqlite.org/backup.html
- `rusqlite`: https://docs.rs/rusqlite/0.39.0/rusqlite/
- age format: https://age-encryption.org/v1
- Zstandard: https://github.com/facebook/zstd
- XDG Base Directory Specification: https://specifications.freedesktop.org/basedir-spec/latest/