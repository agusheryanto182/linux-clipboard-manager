# Release performance and resource measurements

Measured on 2026-12-14 on Debian 13 Trixie/GNOME 48.7/X11, kernel `6.12.121+deb13-amd64`, GTK 4.18.6, SQLite 3.46.1, system Zstandard 1.5.7, Intel Core i5-10300H (4 cores/8 threads), 16 GiB RAM, Rust `1.94.1`. The probe used release binaries and only private temporary XDG directories plus `_JUNIE_TEST_PERF_CLIPBOARD`; it did not read or modify the real clipboard. These results do not establish Bookworm compatibility.

Command:

```bash
cargo build --locked --release
timeout 300s cargo run --locked --release --example release_resource_probe
```

The probe seeded 10,000 synthetic history entries (100 expired), searched for one matching result, cleaned expired rows, created a passphrase-protected age backup, and measured cold/warm popup mapping through X11 `MapNotify`. RSS/PSS came from `/proc/<pid>/smaps_rollup`; CPU time came from `/proc/<pid>/task/*/schedstat`. The popup memory sample was taken 300 ms after mapping; action peak sampling was approximately every 20 ms.

| Workload | Result |
|---|---:|
| Idle `clipboardd` RSS / PSS | 7,064 / 4,122 KiB |
| Idle daemon CPU over 1 s sample | 0.0% |
| Cold popup map / RSS / PSS | 313 ms / 155,984 / 108,878 KiB |
| Warm popup map / RSS / PSS | 308 ms / 156,744 / 109,495 KiB |
| Search, 10,000 entries / 1 match | 21 ms; 2 ms CPU; 8,036 KiB peak RSS |
| Clean, 100 expired entries | 62 ms; 13 ms CPU; 8,072 KiB peak RSS |
| Manual passphrase backup | 1,074 ms; 881 ms CPU; 281,040 KiB peak RSS / 278,053 KiB PSS |

The daemon idle-RAM, idle-CPU, and search targets passed in this run. Popup mapping exceeded the aspirational 200 ms target; GTK process RSS/PSS is about 152/106 MiB after mapping. Passphrase backup has a high peak due to age scrypt and bounded snapshot/encryption buffers; this measures the manual fallback path, not Secret Service recipient encryption. The probe did not packet-capture network traffic; no application network client is configured, so zero network use is expected but was not measured at the packet layer.

These are single-run host measurements, not guarantees. They are not cold-boot measurements and do not include multi-sample confidence intervals. `smem` was unavailable; PSS was read directly from `smaps_rollup`. Do not trade authentication, data integrity, or reliable restore for lower backup memory without a measured design review.