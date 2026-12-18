# Release performance and resource measurements

Re-measured on 2026-12-18 on Debian 13 Trixie/GNOME 48.7/X11, kernel `6.12.122+deb13-amd64`, GTK 4.18.6, SQLite 3.46.1, system Zstandard 1.5.7, Intel Core i5-10300H (4 cores/8 threads), 16 GiB RAM, Rust `1.94.1`. The probe used release binaries and only private temporary XDG directories plus `_JUNIE_TEST_PERF_CLIPBOARD`; it did not read or modify the real clipboard. These results do not establish Bookworm compatibility. The earlier 2026-12-14 figures (313/308 ms popup) were taken on the previous Debian 12/GNOME 43.9/GTK 4.8 host and are superseded.

Command:

```bash
cargo build --locked --release
timeout 300s cargo run --locked --release --example release_resource_probe
```

The probe seeded 10,000 synthetic history entries (100 expired), searched for one matching result, cleaned expired rows, created a passphrase-protected age backup, and measured cold/warm popup mapping through X11 `MapNotify`. RSS/PSS came from `/proc/<pid>/smaps_rollup`; CPU time came from `/proc/<pid>/task/*/schedstat`. The popup memory sample was taken 300 ms after mapping; action peak sampling was approximately every 20 ms.

| Workload | Result |
|---|---:|
| Idle `clipboardd` RSS / PSS | 7,268 / 4,015 KiB |
| Idle daemon CPU over 1 s sample | 0.0% |
| Cold popup map / RSS / PSS | 134 ms / 140,116 / 86,332 KiB |
| Warm popup map / RSS / PSS | 134 ms / 139,968 / 86,219 KiB |
| Search, 10,000 entries / 1 match | 21 ms; 1 ms CPU; 8,216 KiB peak RSS |
| Clean, 100 expired entries | 20 ms; 3 ms CPU; 8,272 KiB peak RSS |
| Manual passphrase backup (scrypt N = 2^18) | 916 ms; 727 ms CPU; 280,212 KiB peak RSS / 276,907 KiB PSS |

Across eight further release runs on the same host, popup map time ranged 125–160 ms (cold and warm). The only run above 200 ms was the very first launch right after a rebuild (308 ms, cold page cache); it is reported here rather than discarded. Forcing `GSK_RENDERER=ngl`, `gl`, or `cairo` gave 130–149 ms, so the default renderer was kept.

The daemon idle-RAM, idle-CPU, search, and popup-open targets passed in these runs. GTK process RSS/PSS is about 137/84 MiB after mapping and is released when the popup closes. Passphrase backup peaks at about 274 MiB because age scrypt uses `128 · r · N` bytes; the cost is now pinned at N = 2^18 (Go age's default). Before this, age calibrated N to about one second per run and the same host produced N = 2^15 to 2^20, i.e. 32 MiB to 1 GiB peak (a measured 2,963 ms / 1,066,636 KiB run). Restore accepts older calibrated backups up to N = 2^20. This measures the manual fallback path, not Secret Service recipient encryption. The probe did not packet-capture network traffic; no application network client is configured, so zero network use is expected but was not measured at the packet layer.

These are single-run host measurements, not guarantees. They are not cold-boot measurements and do not include multi-sample confidence intervals. `smem` was unavailable; PSS was read directly from `smaps_rollup`. Do not trade authentication, data integrity, or reliable restore for lower backup memory without a measured design review.