# Dependency and security review

Reviewed against `Cargo.toml`/`Cargo.lock` on Debian 13 Trixie with Rust 1.94.1. License and MSRV columns come from resolved `cargo metadata`/`cargo info`; “unspecified” means the crate does not declare an MSRV in its package metadata, not that it is incompatible. The reviewed versions are locked by `Cargo.lock`. The package dependencies generated on this host are Trixie-specific; Bookworm has not been built or verified.

| Crate | Locked version | License | Declared MSRV | Features used and purpose |
|---|---:|---|---:|---|
| `age` | 0.13.0 | MIT OR Apache-2.0 | 1.87 | `default-features = false`; PQ identities/recipients and scrypt manual passphrases; streaming authenticated encryption. |
| `clap` | 4.6.10 | MIT OR Apache-2.0 | 1.85 | `derive`; bounded CLI argument parsing and help. |
| `gtk4` | 0.11.5 | MIT | 1.92 | Optional GUI dependency, defaults disabled, `v4_8`; GTK4 native popup/settings UI. |
| `mio` | 1.2.6 | MIT | 1.71 | Defaults disabled, `os-ext`/`os-poll`; X11 fd polling and wakeups. |
| `rusqlite` | 0.39.0 | MIT | Unspecified | Defaults disabled, `backup`/`serialize`; system SQLite 3.40.1, online snapshots, in-memory serialization, FTS5 supplied by system SQLite. |
| `rpassword` | 7.3.1 | Apache-2.0 | 1.60 | Hidden interactive passphrase prompt for explicit manual backup/restore only. |
| `serde` | 1.0.230 | MIT OR Apache-2.0 | 1.71 | `derive`; typed TOML/IPC/portable formats. |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 | 1.71 | Bounded local IPC frames and versioned portable JSON. |
| `secret-service` | 6.0.0 | MIT OR Apache-2.0 | 1.89 | `crypto-rust`; blocking Secret Service DH session for explicit identity setup; requires the user’s Secret Service at runtime. |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 | Unspecified | SHA-256 content deduplication and backup integrity metadata; no custom crypto. |
| `toml` | 1.2.3+spec-1.1.0 | MIT OR Apache-2.0 | 1.85 | Validated XDG settings serialization. |
| `zeroize` | 1.9.2 | Apache-2.0 OR MIT | 1.85 | `serde`; zeroize IPC passphrase wrappers and serialized frame buffers. |
| `zstd` | 0.14.5 | BSD-3-Clause | 1.64 | Defaults disabled, `pkg-config`; streaming compression using the verified system `libzstd` 1.5.4. |
| `x11rb` | 0.14.0 | MIT OR Apache-2.0 | 1.68 | `xfixes`; native X11 selection/event integration without linking Xlib. |
| `tempfile` | 3.27.0 | MIT OR Apache-2.0 | 1.63 | Development-only; isolated private test/probe directories. |

## Runtime/dependency decisions

- The release `clipboardd` links SQLite/libc and does not link GTK. GTK is optional and used by `clipboard` only.
- `ldd` confirms the daemon uses SQLite/Zstandard without GTK, while the UI links GTK4 and its desktop stack. `dpkg-shlibdeps` will resolve package `Depends` during Task 23, not before a package staging tree exists.
- Secret Service access is explicit (`clipboard backup setup`); automated tests use generated in-memory age identities/passphrases and never access the real keyring. Automatic backup remains disabled until portable recovery export/setup is complete.
- `cargo tree -i tokio` reports no Tokio dependency. Secret Service uses its documented blocking interface and the required D-Bus runtime only; no application-wide async runtime is added.
- `cargo-audit` is unavailable on the target and was not installed. No advisory scan is claimed; rerun it in CI or on a machine where the tool is available.
- Wayland, a global shortcut portal, and desktop-managed shortcut APIs remain deferred; no dependency was added to bypass compositor security.

## Deferred or rejected

- `tracing`, `clap_complete`, `cargo-deb`, `keyring`, and a large async runtime are not currently direct dependencies. The user unit and desktop entry are packaged manually; the key store uses explicit Secret Service item attributes.
- `rusqlite` 0.40.x was rejected on the target because `libsqlite3-sys` requires unstable `cfg_select`; 0.44.0 requires SQLite 3.45.3+, while the target supplies 3.40.1.