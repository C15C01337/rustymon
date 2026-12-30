# RustyMon

A read-only Rust process monitor for Linux and Windows. Find a CPU spike, focus on its process tree, compare memory against a baseline and rewind to the sample where a watch fired. The default screen puts CPU, resident memory, I/O and the busiest processes first.

![RustyMon dashboard with eight logical CPU meters and a live process table](docs/dashboard.png)

*The screenshot shows a replay of synthetic data. The [performance report](docs/performance.md) uses measurements from a real Linux host.*

## Start here

Extract the archive for your platform and run the executable from a terminal.

| Platform | Command |
| --- | --- |
| Linux | `./rustymon` |
| Windows PowerShell | `.\rustymon.exe` |

To build from source, install a [Rust toolchain](https://www.rust-lang.org/tools/install) with Rust 1.89 or newer and a native linker. On Windows, the MSVC toolchain uses the C++ build tools and Windows SDK.

```sh
cargo run --release --locked
```

The executable is in `target/release/`. No background service is needed. Use a UTF-8 terminal, preferably 100×24 or larger. At 122×21 or larger the inspector opens beside the table. Smaller screens stack it underneath. Set `NO_COLOR=1` for monochrome or use `--no-mouse` for native terminal text selection.

To explore without collecting anything, try the included 24-second synthetic session. Press **h** for the dashboard above or **3** to explore the events. PID 4412 has sample thread data.

```sh
./rustymon --replay examples/demo.jsonl
```

In PowerShell use `.\rustymon.exe --replay examples\demo.jsonl`. To start in the [split thread view](docs/threads.png), append `--threads 4412`.

### A first investigation

1. The busiest processes appear first. Press **m** to sort by memory and **c** to return to CPU order. Repeating a sort key reverses it. Press **h** for per-core meters.
2. Select a process and press **Enter** to keep it selected as the list changes. The inspector shows resource trends, peaks, its parent and available live details. Press **T** to rank individual threads.
3. Press **s** to isolate the process and its descendants. Press **2** for the tree. The **Listed** line sums CPU, RSS and threads for the rows included in the list, excluding folded and filtered rows. Shared memory can appear in multiple RSS values.
4. Press **b** to set the current snapshot as a baseline, then **d** to sort by RSS change since that moment. A second **b** restores change since the previous sample.
5. Type `/cpu>80 | growth>64M`, press **Enter**, then **w**. Press **Esc** to clear the display filter while keeping the watch. A star identifies a current match. The watch checks all sampled processes and logs a new event on entry into the condition.
6. Press **3** to see activity. Select a **WATCH** event and press **v** to inspect its snapshot. **Esc** goes back, **Space** resumes and **q** exits.

## Keyboard and mouse

| Keys | Action |
| --- | --- |
| `1` `2` `3` or `Tab` | Processes, tree, activity |
| `↑` `↓` or `k` `j` | Select a row. Page Up, Page Down, Home and End move further |
| `Enter` · `T` · `[` `]` | Inspect, toggle thread view, scroll the inspector |
| `f` · `u` | Follow a PID and creation stamp, jump to its visible parent |
| `t` · `z` · `s` | Toggle tree, fold or expand a branch, isolate or release a branch |
| `c` `m` `d` `i` | Sort by CPU, RSS, RSS change or total read + write rate |
| `p` `n` `a` · `r` | Sort by PID, name or age, reverse order |
| `b` · `h` | Toggle memory baseline, toggle logical CPU meters |
| `/` · `Ctrl+U` | Edit the filter, clear the text while editing |
| `w` | Copy the applied filter into a watch, or stop the existing watch |
| `e` · `v` | Toggle activity, open a retained snapshot for an event |
| `Space` · `←` `→` | Pause or resume, step backward or forward. At the newest frame, right requests one sample |
| `+` `-` | Halve or double the refresh period within 50–60,000 ms |
| `Esc` · `?` · `q` | Back or clear, show help, quit |

Click tabs and column headings to change views or sort. Click a selected row to inspect it. The wheel scrolls the list, inspector or help panel. Switching to Activity clears the branch restriction.

## Filters and watches

A space means AND. A pipe means OR. Prefix a single test with `!` to negate it. Use double quotes to group spaces in names. Text searches are case-insensitive substrings. A bare number also matches an exact PID.

| Example | Meaning |
| --- | --- |
| `name:"worker pool" !state:z` | Worker processes excluding zombies |
| `pid:1240 \| ppid:1240` | One PID or its direct children |
| `mem>=256M age<10m` | At least 256 MiB resident, younger than ten minutes |
| `growth>16M \| io>10M/s` | Resident memory increase or high combined throughput |
| `event:gone` | Disappearances in Activity or event output |

Numeric fields are `pid`, `ppid`, `session`, `threads`, `handles` (Windows), `cpu`, `mem` or `rss`, `growth` or `delta`, `age`, `read`, `write` and `io`. Operators are `:`, `=`, `!=`, `>`, `>=`, `<` and `<=`. Sizes use bytes or binary K, M, G and T units. Rates are bytes per second. Age accepts seconds, minutes, hours or days via `s`, `m`, `h`, `d`. CPU accepts a percentage with or without `%`. Unknown numeric values fail comparisons.

`name`, `state` and `event` accept `:`, `=` and `!=`. States include running (R), ready (Q), sleeping (S), waiting (W), blocked (D), stopped (T), zombie (Z), idle (I), dead (X) and unknown (?). Watches accept process conditions only. A watch evaluates interval growth even when the display has a pinned baseline.

## Command line

Examples assume the binary is on PATH. From an extracted archive use the relative command for your platform above.

```sh
rustymon --tree --filter 'mem>64M !chrome'
rustymon --once --sort mem --limit 10
rustymon --threads 1234 --once --interval 250
rustymon --json --count 10 --interval 250
rustymon --events --json --watch 'cpu>80 | growth>64M' --filter 'event:watch' --count 0
rustymon --record run.jsonl --events --count 60
rustymon --replay run.jsonl
rustymon --replay run.jsonl --json --events --filter 'event:cpu'
rustymon --bench 500
rustymon --help
```

- Interactive refresh defaults to 500 ms. The first live frame appears immediately. Rates need two observations.
- `--once` waits one interval for measured rates. `--instant` skips that wait. `--count N` counts snapshots, even on quiet frames with zero events. Zero streams until interrupted or the recording ends.
- Redirecting stdin or stdout selects batch mode. A live batch defaults to one snapshot. A batch replay reads the whole file unless limited by `--once` or `--count`.
- `--json` prints one JSON object per snapshot. With `--events` it prints one per matching event instead. `--limit` applies per snapshot. `--threads PID` opens that PID in the TUI and restricts batch rows to that PID.
- `--no-io` omits per-process I/O. Linux also offers `--workers 2` through `--workers 16` for concurrent reads. Start with the default one reader, then compare [scan latency and CPU cost](docs/performance.md) on your workload.

## Recording and history

`--record FILE` creates a new, unfiltered JSON Lines file. It refuses to overwrite an existing path. Linux requests owner-only permissions. Recordings include process names, IDs, counters, events and any requested thread data. They omit the live inspector's owner, image path and command line. Treat recordings as potentially sensitive. Disk use grows with every sample. Use a finite `--count` for a bounded session.

`--replay FILE` reads recorded data without querying processes on the machine playing it back. The interactive playback interval controls speed. Rates retain their recorded values. Each version 1 line contains a UTC Unix timestamp in milliseconds, interval, scan time in microseconds, platform, host metrics, processes, events and an optional `thread_sample`. Unknown rates are JSON `null`. The reader rejects duplicate PIDs, unsupported versions and lines larger than 64 MiB.

The interactive history defaults to 60 snapshots. `--history` accepts 1–600. A second cap of 32,768 process, event and thread rows limits memory, always keeping the latest snapshot. The activity log keeps up to 2,048 events separately. Enter can still inspect an event after its snapshot expires. For **GONE**, **v** opens the previous snapshot where the process was visible. Pausing stops new requests. One in-flight scan can finish and be recorded.

## Reading the numbers

- Process CPU uses **100% per logical CPU**. A multithreaded process can exceed 100%. Host CPU is normalized to 0–100%. Rates use monotonic time at the process read on Linux or the table query on Windows. At short intervals, clock ticks can briefly put even a busy single thread above 100%. Increase the interval for smoother readings.
- RSS is resident memory on Linux and working set on Windows. Linux reports an approximate RSS in [proc PID stat](https://man7.org/linux/man-pages/man5/proc_pid_stat.5.html). Host used RAM is total minus available memory.
- Linux I/O uses [read_bytes and write_bytes](https://man7.org/linux/man-pages/man5/proc_pid_io.5.html). Windows uses [read and write transfer counters](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-io_counters). These counters have different accounting rules. Dashboard rates sum measured processes and can differ from physical device throughput.
- A dot in a rate or change column means zero. A dash means unavailable, reset or awaiting another sample. **READ~** and **WRITE~** indicate missing counters. Skipped rows can result from access restrictions or processes exiting during collection. Open the inspector only when appropriate because command lines can contain secrets.
- Activity reports first observations after startup (**SEEN**), disappearances (**GONE**), name changes (**RENAME**), crossings of 80% CPU or 10 MiB/s combined I/O, single-sample RSS increases of at least 16 MiB (**GROW**) and entries into a custom watch condition (**WATCH**).

RustyMon combines an interactive process view inspired by [htop](https://htop.dev/) with a sampled timeline. Processes that start and exit between scans can go unseen. Access changes can also cause rows to appear or disappear. For individual file operations, Registry changes and thread events on Windows, [Process Monitor](https://learn.microsoft.com/en-us/sysinternals/downloads/procmon) provides operation-level tracing. RustyMon does not install a driver or modify monitored processes.

## Development

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked --release
```

Linux contributors can run `python3 tools/smoke_tui.py` after the release build to exercise a real pseudo-terminal, including resize, pause, stepping, watch capture, replay, terminal restoration and abrupt disconnection. See [performance and implementation notes](docs/performance.md) for benchmark instructions and platform details.
