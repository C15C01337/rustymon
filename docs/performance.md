# RustyMon 0.1.0 performance report

## Linux process scans

The Linux x86-64 release took **8.33 ms at the median and 10.69 ms at the 95th percentile** across 500 consecutive warm scans with I/O enabled. It averaged 545 processes per scan. The 500 ms default UI period leaves time between scans for the monitor to sleep.

| Mode | Cold scan | Median | p95 | p99 | CPU time per scan¹ | Skipped² |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Default, one reader | 17.63 ms | 8.33 ms | 10.69 ms | 14.40 ms | 8.57 ms | 0 |
| Two readers | 46.22 ms | 6.88 ms | 12.11 ms | 14.11 ms | 11.35 ms | 2 |
| One reader, I/O disabled | 11.57 ms | 6.60 ms | 9.29 ms | 13.06 ms | 6.85 ms | 0 |

¹ Sum of user and kernel CPU time across all threads for the command, divided by 501 scans including the first. Includes startup and shutdown. Scan latency measures wall time and excludes drawing, filtering, serialization and intentional delays.

² Aggregate unreadable process entries across the 500 measured scans. A process can disappear between enumeration and reading.

Two readers reduced median latency but increased CPU consumption and p95 latency on this host. One reader is the default. Use `--no-io` when CPU and memory are the only metrics of interest. Recheck the tradeoff on your own machine.

## Interactive overhead

| Program | CPU, one core | Final RSS | Terminal output per 35 s |
| --- | ---: | ---: | ---: |
| RustyMon 0.1.0 | 4.06% | 3.19 MiB | 142,157 bytes |
| htop 3.4.1 | 9.91% | 6.18 MiB | 98,925 bytes |

The runs covered 545–548 visible PIDs. On this host, RustyMon used less CPU and resident memory at the median. It sent more terminal output, averaging 4.0 KiB/s for the median run compared with 2.8 KiB/s for htop. This matters on a slow remote connection.

These are median results from three measured runs per program in independent 120×32 pseudo-terminals. Each run had a five-second warmup followed by 35 seconds of live monitoring at a 500 ms interval. The test used a fresh home directory, default views, color, a UTF-8 locale and an output reader that discarded the screen contents. The first program alternated between rounds.

The CPU percentage uses each monitor's own user and kernel CPU ticks divided by elapsed time. One full core equals 100%. RSS is the process's resident set at the end of the timed window. Bytes measure output delivered to the terminal, excluding startup. CPU used by an external terminal emulator is outside this measurement.

The two default views collect different data. [htop](https://htop.dev/) includes its own process and thread display settings. RustyMon samples process counters by default and collects thread details only on request. This comparison measures the cost of those default experiences. It cannot establish an overall speed ranking or predict costs for Windows tracing.

## Environment and reproducibility

Measured 2026-12-30 on one Linux x86-64 virtual machine with eight logical CPUs, an Intel Xeon Silver 4216 CPU model and kernel 7.0.0-48-generic. The distributed x86-64 musl binary was built with Rust 1.101.0, thin LTO and one code generation unit. The reference version was htop 3.4.1. The process mix was largely idle. A census immediately before the scans found 283 zombies and 111 idle tasks. Busy services, high process churn, permissions, file limits and the cost of procfs on a particular host can substantially change the numbers. No Windows performance comparison was made.

The machine-readable results include all six TUI runs, the three sets of scan percentiles and aggregate process states. No monitored process names or command lines are included. See [benchmarks.json](benchmarks.json).

To repeat the scan tests on Linux with the packaged executable, run these commands from the extracted directory.

```sh
./rustymon --bench 500 --json
./rustymon --bench 500 --workers 2 --json
./rustymon --bench 500 --no-io --json
```

To repeat the TUI comparison, use the source archive, Python 3 and htop on PATH. No Python packages are needed. Build the Linux release for the same target as the benchmark.

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --locked --target x86_64-unknown-linux-musl
python3 tools/compare_tui.py --binary target/x86_64-unknown-linux-musl/release/rustymon --interval 500 --warmup 5 --seconds 35 --rounds 3
```

On other supported targets, `cargo build --release --locked` builds for the current system. Windows supports `rustymon.exe --bench 500 --json`. The PTY comparison tool uses Linux procfs.

## Implementation notes

- **Linux** reads [process stat](https://man7.org/linux/man-pages/man5/proc_pid_stat.5.html) and, when enabled, [I/O counters](https://man7.org/linux/man-pages/man5/proc_pid_io.5.html) directly from procfs. A bounded file cache uses positional reads. It reserves descriptors for the rest of the program and evicts vanished tasks. Optional workers own disjoint PID sets and exchange a batch per scan. Each task read has a monotonic timestamp so a changing scan duration affects rates less.
- **Windows** uses a reusable buffer for the native [system process information query](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntquerysysteminformation). The normal table requires no per-process handle. Some fields rely on the native [process](https://ntdoc.m417z.com/system_process_information) and [thread](https://ntdoc.m417z.com/system_thread_information) layouts. Windows can change those layouts. The decoder checks record sizes and string offsets. A separate limited-rights query serves the live inspector. Command lines and account names are best effort.
- **Snapshot processing** merges PID-ordered samples in a linear pass. The creation stamp distinguishes PID reuse, including for thread samples, watches, history and baselines. The tree walk is iterative. Filtering and sorting work on row indices.
- **Terminal rendering** draws visible rows on changes, using a bounded message queue and at most one outstanding sampling request. The ANSI renderer groups sparse color changes. On classic Windows console hosts that cannot position the cursor via VT escapes, a separate [console screen buffer](https://learn.microsoft.com/en-us/windows/console/createconsolescreenbuffer) is written with [WriteConsoleOutputW](https://learn.microsoft.com/en-us/windows/console/writeconsoleoutput). This fallback uses 16 colors and one UTF-16 unit per cell. Use a modern UTF-8 terminal for full color and complex Unicode names.
- **Memory** is bounded by both the configured rewind length and the combined row budget. Unchanged process data is shared across snapshots. A single newest snapshot, the activity log and an explicitly pinned baseline can exceed the rewind budget. Recording streams snapshots to disk.

## Verification

The native Linux and static Linux x86-64 builds each passed 44 tests. A real PTY test covers controls, resizing, capture, replay, normal exit, SIGTERM, Ctrl+C and loss of the terminal. The Windows GNU target passed 38 tests under Wine 10.0. The MSVC target passed a compile check. The Windows console fallback was exercised under Wine, including filtered process and thread views. ARM64 Linux passed startup, live sampling and thread replay checks under QEMU. Testing on native Windows and native ARM64 hardware remains outstanding.
