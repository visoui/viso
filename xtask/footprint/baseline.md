# Footprint baseline

Written by `cargo xtask footprint --record`.

- Date: 2026-12-17
- Machine: Apple M4, 16 GiB, macOS 27.2.1 (26B131)
- Toolchain: rustc 1.100.1 (20ddd0171 2026-11-25)
- Linker: ld PROJECT:ld-27200
- Makepad: 70c90b7c0bc0 (2026-09-12)
- Board (the `-board` rows): aarch64, 5 CPUs, 1.9 GiB, Linux 6.16.10-200.fc42.aarch64 (aarch64-unknown-linux-gnu)
- Build: opt-level=3 lto=thin codegen-units=1 panic=unwind strip=symbols debug=false incremental=false; shipping subjects: opt-level=s lto=fat codegen-units=1 panic=unwind strip=symbols debug=false incremental=false
- Each value: the median of 5 runs after one warm-up

## Desktop window: Viso and Makepad

| metric | Viso counter | Makepad counter | Viso list | Makepad list |
|---|---:|---:|---:|---:|
| binary | 10.73 MiB | 12.24 MiB | 10.73 MiB | 12.29 MiB |
| text | 10.00 MiB | 11.38 MiB | 10.00 MiB | 11.41 MiB |
| data | 389.7 KiB | 425.4 KiB | 389.7 KiB | 426.4 KiB |
| bss | 8.8 KiB | 13.8 KiB | 8.8 KiB | 13.8 KiB |
| first frame (ms) | 144.1 | 2178.6 | 135.3 | 2231.6 |
| peak RSS | 100.89 MiB | 346.28 MiB | 101.33 MiB | 348.02 MiB |
| idle RSS | 100.48 MiB | 281.55 MiB | 100.92 MiB | 285.31 MiB |
| peak footprint | 83.81 MiB | 318.89 MiB | 85.74 MiB | 325.52 MiB |
| idle footprint | 33.28 MiB | 165.59 MiB | 35.16 MiB | 172.19 MiB |
| GPU (OS) | 2.73 MiB | 18.91 MiB | 4.42 MiB | 21.39 MiB |
| heap live | 1.67 MiB | 103.22 MiB | 1.89 MiB | 103.61 MiB |
| heap peak | 1.77 MiB | 137.58 MiB | 1.92 MiB | 137.64 MiB |
| idle CPU (ms/s) | 0.0 | 3.3 | 0.0 | 0.0 |
| idle wakeups (/s) | 0.0 | 0.3 | 0.0 | 0.3 |

## Every subject

| subject | binary | text | data | bss | first frame (ms) | peak RSS | idle RSS | peak footprint | idle footprint | GPU (OS) | GPU (budget) | heap live | heap peak | idle CPU (ms/s) | idle wakeups (/s) | click frame p50 (µs) | click frame p95 (µs) | scroll frame p50 (µs) | scroll frame p95 (µs) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| viso/desktop/counter | 10.73 MiB | 10.00 MiB | 389.7 KiB | 8.8 KiB | 144.1 | 100.89 MiB | 100.48 MiB | 83.81 MiB | 33.28 MiB | 2.73 MiB | — | 1.67 MiB | 1.77 MiB | 0.0 | 0.0 | — | — | — | — |
| viso/desktop/list | 10.73 MiB | 10.00 MiB | 389.7 KiB | 8.8 KiB | 135.3 | 101.33 MiB | 100.92 MiB | 85.74 MiB | 35.16 MiB | 4.42 MiB | — | 1.89 MiB | 1.92 MiB | 0.0 | 0.0 | — | — | — | — |
| viso/embedded-cpu/counter | 4.85 MiB | 4.59 MiB | 176.0 KiB | 7.2 KiB | 133.4 | 89.84 MiB | 89.55 MiB | 23.88 MiB | 23.69 MiB | 96.0 KiB | — | 2.87 MiB | 2.87 MiB | 0.0 | 0.0 | — | — | — | — |
| viso/embedded-cpu/list | 4.85 MiB | 4.59 MiB | 176.0 KiB | 7.2 KiB | 136.0 | 95.78 MiB | 94.47 MiB | 29.78 MiB | 28.59 MiB | 96.0 KiB | — | 4.34 MiB | 4.34 MiB | 0.0 | 0.0 | — | — | — | — |
| viso/headless/counter | 11.02 MiB | 10.31 MiB | 384.1 KiB | 2.7 KiB | 7.8 | 16.02 MiB | — | 4.75 MiB | — | — | 1.07 MiB | 3.08 MiB | 3.08 MiB | — | — | 26 | 33 | — | — |
| viso/headless/list | 11.02 MiB | 10.31 MiB | 384.1 KiB | 2.7 KiB | 5.5 | 17.23 MiB | — | 5.81 MiB | — | — | 1.13 MiB | 4.12 MiB | 4.13 MiB | — | — | 25 | 30 | 26 | 250 |
| viso/embedded-cpu-headless/counter | 9.20 MiB | 8.61 MiB | 289.2 KiB | 2.3 KiB | 7.2 | 16.11 MiB | — | 4.86 MiB | — | — | 325.2 KiB | 2.86 MiB | 2.86 MiB | — | — | 26 | 35 | — | — |
| viso/embedded-cpu-headless/list | 9.20 MiB | 8.61 MiB | 289.2 KiB | 2.3 KiB | 5.5 | 17.38 MiB | — | 5.98 MiB | — | — | 385.6 KiB | 3.88 MiB | 3.89 MiB | — | — | 27 | 31 | 24 | 249 |
| makepad/desktop/counter | 12.24 MiB | 11.38 MiB | 425.4 KiB | 13.8 KiB | 2178.6 | 346.28 MiB | 281.55 MiB | 318.89 MiB | 165.59 MiB | 18.91 MiB | — | 103.22 MiB | 137.58 MiB | 3.3 | 0.3 | — | — | — | — |
| makepad/desktop/list | 12.29 MiB | 11.41 MiB | 426.4 KiB | 13.8 KiB | 2231.6 | 348.02 MiB | 285.31 MiB | 325.52 MiB | 172.19 MiB | 21.39 MiB | — | 103.61 MiB | 137.64 MiB | 0.0 | 0.3 | — | — | — | — |
| makepad/desktop-stock/counter | 11.67 MiB | 10.81 MiB | 425.2 KiB | 13.7 KiB | — | — | — | — | — | — | — | — | — | — | — | — | — | — | — |
| viso/embedded-cpu-board/counter | 3.76 MiB | 3.62 MiB | 142.5 KiB | 3.5 KiB | 20.0 | 11.73 MiB | 11.73 MiB | — | — | — | — | 5.14 MiB | 5.14 MiB | 0.0 | 0.0 | — | — | — | — |
| viso/embedded-cpu-board/list | 3.76 MiB | 3.62 MiB | 142.5 KiB | 3.5 KiB | 20.0 | 12.03 MiB | 12.03 MiB | — | — | — | — | 5.38 MiB | 5.38 MiB | 0.0 | 0.0 | — | — | — | — |
| viso/embedded-gpu-board/counter | 4.26 MiB | 4.10 MiB | 153.6 KiB | 5.6 KiB | 120.0 | 140.89 MiB | 140.89 MiB | — | — | — | — | 6.70 MiB | 6.70 MiB | 0.0 | 0.0 | — | — | — | — |
| viso/embedded-gpu-board/list | 4.26 MiB | 4.10 MiB | 153.6 KiB | 5.6 KiB | 110.0 | 141.05 MiB | 141.05 MiB | — | — | — | — | 6.93 MiB | 6.93 MiB | 0.0 | 0.0 | — | — | — | — |
