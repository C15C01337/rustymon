# Find a spike three minutes after it happened

A CPU spike can disappear from live history before you connect to a server. If RustyMon was recording at the time, you can open the exact sample, inspect the busy processes and compare the seconds on either side. The examples use RustyMon 0.3.0 or later.

## Try the incident

The binary packages include a synthetic recording with **300 processes, eight logical CPUs and 601 snapshots**. At 500 ms between readings, it covers exactly five minutes. Replaying it reads no local process data.

```sh
./rustymon --replay examples/rewind-demo.jsonl --info
./rustymon --replay examples/rewind-demo.jsonl --seek last-spike
```

In Windows PowerShell, use `.\rustymon.exe` and `examples\rewind-demo.jsonl`. For a source checkout, first run `cargo build --release --locked` and `python3 tools/rewind_demo.py examples/rewind-demo.jsonl`. The generator creates a new file and refuses to overwrite one. Use the executable in `target/release/`.

The recording ends at **09:45:00 UTC**. The second command opens the Cores view paused at **09:42:00**. CPU 6 rose from 20% to 95%. The footer shows how far the sample is from the end of the recording. The `rewind 29.5s` indicator describes the surrounding snapshots currently in memory.

![RustyMon paused at the spike on logical CPU 6, three minutes before the end of a synthetic recording](rewind-incident.png)

Press **v**, then lowercase **l**. PID 4010, `worker-pool`, rose from 15% to 90% in the same interval. **←** and **→** step through adjacent samples. **Space** plays forward and **q** exits. These are process rates across all CPUs. Proving which task ran on CPU 6 would require scheduling data.

![The process table sorted by change in CPU use, with worker-pool up 75 percentage points](rewind-processes.png)

For a script, jump to the same sample by time and return just the process with the largest rise.

```sh
./rustymon --replay examples/rewind-demo.jsonl --ago 3m --sort rise --limit 1 --json
```

The expected timestamp is `1786614120000` and the process has `pid` 4010 and `cpu_delta` 75.

## Why 600 snapshots can mean 52.5 seconds

Each snapshot here needs at least 308 rows. The default 32,768-row limit fits 106 such snapshots. There are 105 intervals between them. The last 52.5 seconds of this recording contain no spike.

```sh
./rustymon --replay examples/rewind-demo.jsonl --seek latest --cores --history 600
```

Press **Home** and move down to CPU 6. The amber `row cap` indicator explains why the window stopped growing.

![At 09:45 the default row budget kept 106 snapshots spanning 52.5 seconds. The spike is outside that window.](rewind-limited.png)

Quit and repeat with a larger row budget. This time the incident is visible in the chart and the recent spike list.

```sh
./rustymon --replay examples/rewind-demo.jsonl --seek latest --cores --history 600 --history-rows 200000
```

![The same CPU at the same time with 600 snapshots retained. A red bar marks the earlier spike.](rewind-extended.png)

Click the red bar or press **,** to jump back. The chart covers samples from the oldest in memory through the cursor. If several readings share a column, RustyMon picks the highest spike or, if there was no spike, the peak load. The current reading has its own column. Horizontal spacing follows sample order. The displayed span uses the recorded timestamps, even if playback speed changes.

For this trace, 600 samples need just over 184,800 rows. A 200,000-row allowance leaves some headroom. The result depends on process count, CPU count, thread samples, events and spikes. Filtering the displayed rows does not shrink a stored snapshot.

## Collect on a server before the incident

Start the recorder in a session that survives your logout. The parent directory must already exist. Choose a private location and a fresh name for every run.

```sh
./rustymon --record-dir server-run --record-mib 256 --watch 'cpu>80'
```

This runs in the foreground without drawing the TUI. Stop it with **Ctrl+C** or use `--count N` for a finite test. No service is installed. A new monitor cannot recover activity that happened before capture started.

Use a second terminal while collection continues.

| Command after `./rustymon --replay server-run` | Result |
| --- | --- |
| `--info` | Size, file count, first and last timestamps and elapsed span. Add `--json` for millisecond values. |
| `--seek latest` | Pause at the newest completed sample. |
| `--seek last-spike` | Find the most recent sample with a recorded logical CPU spike. |
| `--seek last-alert` | Find the latest new rule match. |
| `--seek last-watch` | Find the latest recorded entry into a watch condition. A watch must have been active. |
| `--ago 3m` | Select the sample at or immediately before three minutes from the end. |
| `--ago 3m --seek last-spike` | Search for the last spike at or before that cutoff. |

`--ago` accepts a positive integer with `ms`, `s`, `m` or `h`. A seek returns one snapshot in batch mode. Add `--count 0` to continue to the end. With no seek, ordinary replay begins at the first retained sample. Each replay freezes the available files and lengths when opened. Reopen it to see newer samples.

**Disk retention.** The default 256 MiB limit applies to active JSONL files in one rolling session. The writer removes the oldest complete segments as needed. It stops with an error if an individual snapshot exceeds the budget or the 64 MiB line limit. A partial final line in the active rolling segment is ignored. `--info` reads the endpoints, so the reported span can include gaps and does not validate every intervening sample. A clock reversal can make the span unknown.

**Storage and privacy.** Estimate a budget from a representative run, then check the observed time span with `--info` after rotation begins. Doubling the interval roughly halves the sample volume but can miss short bursts. Open replays may keep retired files allocated until closed. Previous run directories need their own cleanup. Recordings contain names, identifiers, counters, events and rule reasons. Protect them as operational data. The existing `--record FILE` command creates a single growing file without rotation.

## Measured replay costs

The following are medians from seven timed trials per case after one warmup. Each trial started a fresh optimized Linux x86-64 musl executable on the same 56.12 MiB synthetic trace. The test machine reported an Intel Xeon Silver 4216. The [raw timings and resident sizes](rewind-benchmarks.json) include every trial.

| Starting point | Context in RAM | Demo open time | Demo RSS | RSS with changing I/O |
| --- | ---: | ---: | ---: | ---: |
| Latest, defaults | 29.5 s | 107 ms | 3.19 MiB | 7.36 MiB |
| Latest, 600 requested with default row limit | 52.5 s | 170 ms | 3.59 MiB | 11.00 MiB |
| Latest, 600 requested with 200,000 rows | 4 min 59.5 s | 911 ms | 7.76 MiB | 50.08 MiB |
| Last spike three minutes back, defaults | 29.5 s | 246 ms | 3.20 MiB | 7.37 MiB |

**Recommendation.** Keep the default row limit for everyday use. The [second workload](rewind-changing-io.json) changes the read counters of 288 otherwise idle workers by 512 bytes per sample. That one change made the 600-snapshot replay use over six times as much resident memory. Both runs fit the same number of rows. For an incident already on disk, a direct seek keeps only the nearby context in RAM.

The first implementation of seek loaded all 600 requested samples before discarding most of them. On the same trace, reading backwards and stopping at the row budget reduced the median for the capped case from 871 ms to 170 ms. This measures two development builds of the same feature.

The Linux test includes process startup, input decoding and the first TUI draw through the pause notice in a 140×32 pseudo-terminal with `NO_COLOR=1`. It reads `VmRSS` at pause. Terminal rasterization and live sampling are outside the measurement. Most simulated processes are idle and can share unchanged readings, so memory usage can be higher on active hosts. Searches scan backwards through stored data and can take longer for distant or absent incidents.

To repeat the experiment from source on Linux, build an optimized binary and run the test against it. The script generates its own temporary trace, checks both the UI labels and batch lookup and deletes the trace on exit.

```sh
cargo build --locked --release --target x86_64-unknown-linux-musl
python3 tools/bench_rewind.py target/x86_64-unknown-linux-musl/release/rustymon --runs 7
python3 tools/bench_rewind.py target/x86_64-unknown-linux-musl/release/rustymon --runs 7 --changing-io
```

Pass `--compare PATH` to include an earlier executable that supports seek for the capped case. The musl target must be installed for the exact build above. For a native build, use `cargo build --locked --release` and omit the executable argument to the Python script.
