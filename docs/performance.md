# RustyMon 0.2.0 performance report

The Linux x86-64 release scanned **546 processes in 5.43 ms at the median** with I/O and detection enabled. The previous 0.1.0 release took 9.57 ms on the same host. The size of the gain depends on the process mix. With only live processes, the new default took 4.24 ms compared with 4.08 ms previously. Two readers reduced that to 3.15 ms at the cost of more CPU time.

[Host data and all nine terminal runs](benchmarks.json) · [Isolated measurements](benchmarks-isolated.json) · [Reproduction commands](#repeat-the-comparison)

## Scan latency

All timings in the tables below are milliseconds. Each row represents a single cold scan followed by 500 consecutive warm scans, with no rendering, serialization or intentional wait. The timing includes collection, rate calculation, event generation and any enabled detection. The cold scan includes initial metadata collection. The p50, p95 and p99 columns refer only to the warm scans.

| Mixed host | PIDs | Cold | p50 | p95 | p99 | CPU/scan | Skipped |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 0.2.0 default | 546 | 20.85 | **5.43** | 9.40 | 18.15 | 6.06 | 4 |
| `--no-detect` | 546 | 21.39 | 5.31 | 7.99 | 12.68 | 5.69 | 0 |
| `--fresh` | 546 | 26.54 | 12.11 | 18.86 | 24.11 | 12.89 | 5 |
| `--no-io` | 546 | 21.48 | 4.42 | 11.15 | 26.99 | 5.53 | 0 |
| `--workers 2` | 546 | 70.92 | 5.36 | 9.34 | 15.60 | 7.65 | 1 |
| `--cores` only | 0 | 0.41 | 0.04 | 0.30 | 1.05 | 0.10 | 0 |
| 0.1.0 default | 546 | 28.96 | 9.57 | 18.56 | 24.95 | 11.08 | 0 |

The 43.3% drop in median scan time reflects a host with 283 zombie entries. The default build reused an average of 282.2 final readings per scan. The cache has a short lifetime and checks process and parent directory identities. At interactive intervals a greater fraction of the cache can expire between scans. The terminal tests below include those refreshes. The standalone CPU path took **39.66 µs** at the median for eight logical CPUs and skipped process enumeration.

**PIDs** is the rounded mean process count. **CPU/scan** divides total user and kernel CPU time across all threads, including startup and shutdown, by 501. It can exceed elapsed time with multiple readers. **Skipped** counts all process entries that could not be read over 500 scans. This can happen when a process disappears during enumeration.

### What happens with more live processes?

The first workload adds 192 sleeping processes to the mixed host. The second starts 256 sleeping processes in a fresh PID namespace with just the measurement program and scanner. No finished readings were reused in that second workload.

| Workload and build | PIDs | Cold | p50 | p95 | p99 | CPU/scan | Skipped |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Mixed + 192 · 0.1.0 | 738 | 46.34 | 11.43 | 15.22 | 20.46 | 11.78 | 0 |
| Mixed + 192 · 0.2.0 | 738 | 63.04 | 9.17 | 15.66 | 20.18 | 10.12 | 0 |
| Mixed + 192 · 0.2.0 with two readers | 738 | 124.50 | 8.20 | 13.04 | 20.88 | 12.68 | 0 |
| Live · 0.1.0 | 258 | 9.84 | 4.08 | 8.30 | 11.61 | 4.59 | 0 |
| Live · 0.2.0 | 258 | 20.45 | 4.24 | 6.34 | 10.04 | 4.47 | 0 |
| Live · 0.2.0 with two readers | 258 | 48.02 | 3.15 | 6.72 | 9.38 | 5.52 | 0 |

One reader is the default. With 738 processes the median fell 19.8% from 0.1.0, while p95 rose slightly. With only live processes the median rose 4.0%, while p95 fell. Two readers helped the median in both runs and used more CPU. For short one-off commands, consider cold scan time as well. The prior version had no image checks. Small differences can reflect host load and test order.

## Interactive overhead

| Program | CPU, one core | Final RSS | Terminal output over 35 s |
| --- | ---: | ---: | ---: |
| RustyMon 0.2.0 | 4.086% | 3.76 MiB | 185,409 bytes |
| RustyMon 0.2.0 `--compact` | 4.143% | 3.98 MiB | 149,445 bytes |
| htop 3.4.1 | 10.085% | 6.13 MiB | 98,859 bytes |

On this host the full RustyMon dashboard used 59.5% less CPU time and 38.7% less final RSS than [htop](https://htop.dev/) at the median. It emitted more terminal data, about 5.2 KiB/s compared with 2.8 KiB/s. Compact mode reduced RustyMon's output by 19.4% and showed more process rows. It still sent more bytes than htop.

Each value is the median of three runs. Each program ran first once. Each run used a fresh home directory, a separate 120×32 color PTY, UTF-8, 500 ms updates, five seconds of warmup and 35 seconds of measurement. The host had 545–546 visible PIDs. CPU uses process user and kernel ticks divided by wall time, where one full core equals 100%. RSS is the final resident set, excluding the terminal emulator. Output counts bytes read from the PTY after warmup. These figures exclude the external cost of rendering those bytes.

The programs have different default views and data sources. RustyMon requests detailed thread data only on demand. This measures overhead for these specific configurations. It cannot predict performance across machines or compare operation-level tracing with sampling.

## Environment

Measured on 2026-12-30 in a Linux x86-64 virtual machine with eight logical CPUs, Intel Xeon Silver 4216, kernel 7.0.0-48-generic and Rust 1.101.0. Both RustyMon releases used the x86-64 musl build. The initial host census contained 148 sleeping, 112 idle, 283 zombie, one blocked and one running process. Different permissions, file limits, procfs costs, process churn and active workloads can materially change the results. The measurement files contain aggregate statistics and no monitored process names or command lines.

## Repeat the comparison

For a quick local check, use the unpacked binary. Windows supports the same benchmark command with `.\rustymon.exe`. `--workers` is specific to Linux.

```sh
./rustymon --bench 500 --json
./rustymon --bench 500 --no-io --json
./rustymon --bench 500 --cores --json
```

For the full Linux experiment use a source checkout, Python 3, htop, a [musl release build](build.md) and an optional 0.1.0 binary. The benchmark creates temporary sleeping processes and reaps them when the scan comparison finishes. Omit `--baseline` or `--extra-processes` to skip those measurements. The PTY tests take about six minutes.

```sh
python3 tools/measure.py --baseline /path/to/rustymon-0.1.0 --extra-processes 192 > host.json
```

The second test uses an isolated Linux PID namespace and a private procfs mount. Run only on a host where your account can create these namespaces. Results for the live-process comparison are under `extra`. The initial measurements in this namespace cover only the measurement program and the scanner.

```sh
unshare --mount-proc --pid --fork python3 tools/measure.py \
  --baseline /path/to/rustymon-0.1.0 --extra-processes 256 --rounds 0 > isolated.json
```

### How the collector works

- Linux reads [process stat](https://man7.org/linux/man-pages/man5/proc_pid_stat.5.html) and [I/O counters](https://man7.org/linux/man-pages/man5/proc_pid_io.5.html) with positional reads from a bounded file cache. A reused buffer holds directory entries. Each worker owns its PID group. Every live counter is sampled on each pass and each process gets its own monotonic observation time.
- The kernel retains [zombie entries until they are reaped](https://man7.org/linux/man-pages/man2/waitpid.2.html). RustyMon can reuse the final reading of up to 4,096 single-thread zombies for 1–2 seconds while the process and parent directory identities still match. It recomputes age on every pass. `--fresh` disables this reuse and refreshes image checks.
- Windows queries a reusable [system process information buffer](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntquerysysteminformation). The decoder checks sizes and offsets for native [process](https://ntdoc.m417z.com/system_process_information) and [thread](https://ntdoc.m417z.com/system_thread_information) records. The native layouts can change. Image checks and the live inspector use separate limited-access queries.
- The detector caches match bits per PID and creation stamp. Identity and name changes refresh image checks. Otherwise the refreshes spread over 5–10 seconds. Dynamic conditions still run on every evaluated sample. See [coverage and privacy](rules.md#coverage-and-privacy).
- PID-ordered snapshots merge in a linear pass. The creation stamp distinguishes PID reuse for history, watches, threads and baselines. Tree traversal is iterative. Filtering and sorting operate on row indices.
- The UI keeps at most one sampling request outstanding and draws the visible rows. Unchanged readings share memory across snapshots. ANSI output groups sparse changes by style. Classic Windows consoles use a separate [console screen buffer](https://learn.microsoft.com/en-us/windows/console/createconsolescreenbuffer) with [WriteConsoleOutputW](https://learn.microsoft.com/en-us/windows/console/writeconsoleoutput), 16 colors and one UTF-16 unit per cell.

### Platform checks

Native Linux and static x86-64 Linux each passed 68 tests. Real PTY runs covered color and monochrome, keyboard controls, resize, capture, replay, terminal restoration and disconnects. A controlled load pinned to CPU 2 produced a 60% to 100% spike at a 200 ms interval. The Windows GNU build passed 61 tests and all five console views were exercised under Wine. The MSVC target passed a compile check. The Linux ARM64 binary was checked under QEMU user emulation. This run includes no native Windows or ARM64 performance measurements.
