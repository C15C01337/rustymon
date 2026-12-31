# RustyMon user guide

[Download and run](../README.md#download-and-run) · [Controls](#keyboard-and-mouse) · [Filters](#filters-and-watches) · [Command line](#command-line) · [Recordings](#history-recordings-and-privacy) · [Metrics](#reading-the-numbers)

## Investigate a spike

![Cores view with a selected CPU, spike times, histories and the busiest processes at the sample](cores.png)

1. Press **5** or click a CPU chart. Select a logical CPU with **↑** or **↓**. **Enter** pauses on its highest reading in the retained history up to the current sample.
2. Press **,** or **.** to step between spike samples. The default trigger requires both a load of at least **75%** and a rise of at least **30 percentage points** from the previous reading. Adjust both with `--spike-at 85 --spike-rise 40`.
3. Press **v** to see processes at that instant. Press **l** to rank by CPU increase, then **Enter** to inspect a process or **T** for threads. The process list covers **all CPUs**. These samples can help identify likely contributors, but they cannot prove which task ran on a particular CPU.
4. Press **←** and **→** to compare neighboring samples. **Space** resumes.

The status line shows the **time span held in memory** next to `rewind`. A `row cap` warning means the row budget is constraining history. On the Cores chart, a column spanning multiple samples shows the highest spike in that group, or the peak load if no spike was recorded. Clicking the column selects that exact sample.

Process CPU uses 100% per logical CPU. A multithreaded process can exceed 100%. Each logical CPU and the host total range from 0 to 100%. Host and process rates need two counter readings. Changes in rates need three.

## Review suspicious processes

![Review view listing four flagged processes, the selected row's two findings and five recent alerts](review.png)

Press **4** to open Review. It ranks active findings by score and shows how many executable paths were readable. **Enter** opens the inspector, **v** shows the parent branch and **A** opens the alert history. From Activity, press **v** to return to the matching snapshot.

The built-in rules check executable locations, certain system-like names and unusual parent-child pairs. The score is a review priority, with a maximum of 100. Routine software can trigger these heuristics. Verify each finding against the workload and expected image path. RustyMon takes no action against a process.

```sh
rustymon --suspicious --filter 'risk>=70'
rustymon --rules examples/rules.json --list-rules
rustymon --rules examples/rules.json --suspicious
rustymon --events --filter 'event:alert' --json --count 0
```

The [rule guide](rules.md) covers all built-ins, exact path exceptions, sustained conditions and coverage limits. Use `--fresh` to refresh cached metadata every sample or `--no-detect` to turn off rule evaluation and its image lookups.

## Keyboard and mouse

| Keys | Action |
| --- | --- |
| **1** **2** **3** **4** **5** | Processes, Tree, Activity, Review, Cores. **Tab** and **Shift+Tab** cycle views |
| **↑** **↓** or **k** **j** | Select. Page Up, Page Down, Home and End move further |
| **Enter** · **T** · **[** **]** | Inspect, toggle thread detail, scroll the inspector |
| **f** · **u** | Follow a process instance, jump to its visible parent |
| **t** · **z** · **s** | Toggle tree, fold or expand, isolate a branch or release it |
| **c** **l** **m** **d** **i** **x** | Sort by CPU, CPU rise, RSS, RSS change, total I/O or risk |
| **p** **n** **a** · **r** | Sort by PID, name or age. Repeat a key or press **r** to reverse |
| **b** | Pin the current memory baseline, or return to per-sample change |
| **h** · **H** | Toggle dashboard CPU charts, toggle compact layout |
| **/** · **Ctrl+U** · **w** | Edit a filter, clear input, arm or stop a watch |
| **e** · **A** · **v** | Toggle Activity, show alerts, open the selected context |
| **,** **.** · **←** **→** | Step through spikes or individual samples. Right at the latest frame requests one sample |
| **Space** · **+** **-** | Pause or resume, halve or double the refresh period |
| **Esc** · **?** · **q** | Back or clear, help, quit |

Click tabs, CPU charts or column headings to navigate. Click the selected process to inspect it. The wheel scrolls the list, inspector or help. Use `--no-mouse` for native terminal selection or set `NO_COLOR=1` for monochrome. The inspector moves below the table on narrow screens.

## Filters and watches

Press **/**, type an expression and press **Enter**. Terms separated by spaces must all match. A pipe separates alternatives. Prefix a test with `!` to invert it. Double quotes preserve spaces in text. A bare word matches a process name substring, ignoring case. A bare number also matches an exact PID.

| Expression | What to look for |
| --- | --- |
| `name:"worker pool" !state:z` | A worker name excluding zombies |
| `pid:1240 \| ppid:1240` | PID 1240 or a direct child |
| `rise>=30pp cpu>=75` | A process whose CPU climbed by at least 30 points to at least 75% |
| `mem>=256M age<10m` | Large young processes |
| `growth>16M \| io>10M/s` | Rapid RSS growth or heavy combined I/O |
| `suspicious !rule:temp-image` | Flagged rows excluding those with a temporary image finding |
| `event:gone` | Disappearances in Activity or event output |

**w** copies the current process filter into a watch. **Esc** then clears the filter while the watch remains active. A star indicates a current match. A **WATCH** event fires when a process enters the condition. Watches check all sampled processes and always use interval growth. Set **b** to compare displayed RSS against a pinned sample, then press **d** to find the largest increases.

Numeric fields include `pid`, `ppid`, `session`, `threads`, `handles` (Windows), `cpu`, `rise`, `risk`, `mem` or `rss`, `growth` or `delta`, `age`, `read`, `write` and `io`. Use `:`, `=`, `!=`, `>`, `>=`, `<` or `<=`. Sizes use bytes or binary K, M, G and T units. Rates use bytes per second. Age accepts `s`, `m`, `h` or `d`. Unknown numbers fail comparisons. Text fields `name`, `state`, `rule` and `event` accept `:`, `=` and `!=`. Event filters apply to Activity and event output.

## Command line

Examples below assume the executable is on PATH. For an unpacked binary, use the relative path shown in the [download table](../README.md#download-and-run).

```sh
rustymon --once --sort rise --limit 10
rustymon --threads 1234 --once -i 250
rustymon --tree --filter 'mem>64M !chrome'
rustymon --cores --json --count 10 -i 250
rustymon --spikes --count 0 --json
rustymon --events --watch 'growth>64M' --filter 'event:watch' --count 0
rustymon --record run.jsonl --events --count 60
rustymon --replay run.jsonl --suspicious
rustymon --bench 500 --json
rustymon --help
```

- The TUI starts immediately and refreshes every 500 ms. `--interval` accepts 50–60,000 ms. `--compact` keeps sampling and history active while reducing chart redraws.
- Redirecting input or output selects batch mode. Live batches default to one snapshot except for continuous `--record-dir` capture. `--once` waits for measured rates. `--instant` skips warmup. `--count` counts samples, including quiet ones. Zero streams until interrupted or the recording ends.
- `--json` writes one JSON object per snapshot. With `--events` or `--spikes` it writes one object per matching event or spike. `--limit` applies within each snapshot. Standalone batch `--cores` and `--spikes` skip process enumeration unless a recording, watch or custom policy needs it.
- `--no-io` disables per-process I/O collection. Linux supports `--workers 1` through `--workers 16`. Compare [scan latency, CPU use and terminal traffic](performance.md) before increasing the reader count.

## History, recordings and privacy

### How far back can I go?

By default you have about 30 seconds of history. The TUI keeps up to `--history` snapshots (1–600, default 60). The default 32,768-row budget counts processes, events, logical CPUs, spikes and thread entries before filtering. The newest sample always stays. Activity retains up to 2,048 events separately. For **GONE**, **v** opens the previous sample if it is still available.

On the [five-minute demo](rewind.md), 300 processes and eight CPUs use at least 308 rows per sample. At two samples per second the difference is visible.

| Options | Snapshots kept at the end | Time between oldest and newest |
| --- | ---: | ---: |
| Defaults | 60 | 29.5 s |
| `--history 600` | 106 | 52.5 s |
| `--history 600 --history-rows 200000` | 600 | 4 min 59.5 s |

Raising `--history-rows` allows more RAM use. Row size and the number of rows per sample vary. Pausing a live TUI stops new requests. One scan already in flight can finish and be recorded.

### Catch an incident before login

Start the recorder in a session that will survive logout. Choose a private parent directory. The collector stays in the foreground without drawing a TUI. Use a fresh directory name each time.

```sh
./rustymon --record-dir server-run --record-mib 256
```

From another terminal, check the retained time and open the most recent recorded spike.

```sh
./rustymon --replay server-run --info
./rustymon --replay server-run --seek last-spike
```

Each replay opens a fixed view of completed samples. Reopen to include newer data. Use `--seek latest`, `--seek last-alert` or `--seek last-watch` for other starting points. `--ago 3m` uses the end of the recording as its reference. With both flags, the search excludes newer matches. A seek pauses the TUI and returns a single snapshot in batch mode unless you set `--count`.

The default 256 MiB limit applies to active JSONL files in **one** rolling session. Old segments rotate out together, so the time covered varies. Open readers can hold disk blocks after rotation. Earlier session directories need separate cleanup. Use **Ctrl+C** to stop the collector or `--count N` to stop after N samples. No background service is installed.

### Single files and privacy

`--record FILE` creates a new, unfiltered JSON Lines file. It refuses to overwrite an existing path. Linux requests owner-only permissions. Recordings include names, IDs, counters, findings, events and any requested thread samples. They omit the live inspector's owner, executable path and command line. Names and custom rule reasons can still be sensitive. Disk use grows with every sample. On Linux, run `./rustymon --record server.jsonl --count 0 > /dev/null` to keep recording in batch mode. A redirected live command otherwise defaults to one sample. Use a positive `--count` for a bounded session.

`--replay PATH` reads version 1 or 2 recordings without querying local processes. Playback speed changes the delay between frames and leaves recorded rates intact. New version 2 snapshots include UTC Unix time in milliseconds, scan duration in microseconds, platform, host counters, logical CPU IDs, spikes, processes, events and optional thread data. Unavailable rates are JSON `null`. The reader rejects duplicate PIDs, invalid versions and lines larger than 64 MiB.

Rolling capture stores the same sensitive data. Use a private parent directory. Linux requests mode `0700` for a new rolling directory and `0600` for files. On Windows, choose a directory with appropriate inherited permissions.

## Reading the numbers

- RSS is approximate resident memory on Linux and working set on Windows. Shared pages can count toward multiple processes. Host memory used equals total minus available. The **Listed** line sums only visible list members, excluding filtered and folded rows.
- Linux uses [process I/O counters](https://man7.org/linux/man-pages/man5/proc_pid_io.5.html) and Windows uses [transfer counters](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-io_counters). Accounting differs. The summed rates can differ from physical disk throughput. A tilde beside READ or WRITE means some counters were missing.
- A dot indicates zero in rate or change columns. A dash means unavailable, reset or awaiting another reading. Timing granularity can produce brief overshoots at short intervals.
- Activity includes **SEEN**, **GONE**, **RENAME**, crossings of 80% CPU or 10 MiB/s combined I/O, interval RSS increases of at least 16 MiB (**GROW**), **WATCH** and **ALERT**.

RustyMon draws inspiration from [htop](https://htop.dev/). Sampling can miss short-lived processes, and access changes can cause rows to appear or disappear. For individual file operations, Registry changes or thread events on Windows, [Process Monitor](https://learn.microsoft.com/en-us/sysinternals/downloads/procmon) provides operation-level tracing.
