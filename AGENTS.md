# Agent Instructions

Before each coding task, read `AGENTS.md`, `GOALS.md`, `PLANS.md`, and `PROGRESS.md`; read `ARCHITECTURE.md` for the current environment and technical decisions. Work on one planned task at a time and keep scope to the current milestone.

## Safety and privacy

- Never read, log, transmit, overwrite, or use the user's actual clipboard in tests. Use synthetic text and a unique non-`CLIPBOARD` X11 selection.
- Do not read/write keyring entries except isolated synthetic test entries; never emit text or secrets in diagnostics.
- Do not install system packages, change GNOME/dconf shortcuts, enable persistent services, or use privileges without explicit user approval.
- Do not modify unrelated user files or `.junie`. Keep all application data under XDG directories with user-only permissions.
- Treat X11 source identity and sensitivity hints as best effort. Do not claim clipboard contents are fully secret-detectable or the database is encrypted at rest.

## Engineering workflow

- Rust-first; prefer standard library, small dependencies, bounded data/queues, a synchronous design, and safe Rust. Avoid a large async runtime unless a measured integration requirement needs one.
- Follow `PLANS.md`; for behavior changes, add a reproducer/test, run it to show the failure, make the smallest fix, then rerun the focused test.
- After a task, run applicable `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and `cargo build --release`; adapt to available features and explain any desktop-only limitation.
- Inspect dependency maintenance, MSRV, system-library compatibility, licenses and advisories before adding dependencies. Never weaken or disable a failing test.
- Update `PROGRESS.md` and documentation as each task completes. Commit only focused completed tasks; when committing, include `--trailer "Co-authored-by: Junie <junie@jetbrains.com>"`.