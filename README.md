# RustyMon

**A terminal process monitor for Linux and Windows, written in Rust.** Follow a process from its parent down to individual threads, compare CPU and memory use, and see what was running when a spike hit. RustyMon runs locally as a single executable and leaves the processes it monitors untouched.

[Download](https://github.com/C15C01337/rustymon/releases/latest) · [User guide](docs/usage.md) · [Detection rules](docs/rules.md) · [Benchmarks](docs/performance.md) · [Changelog](CHANGELOG.md) · [MIT license](LICENSE)

![RustyMon terminal dashboard showing per-core CPU histories, memory and I/O above a process table sorted by CPU usage](docs/dashboard.png)

*The dashboard running the [included demo](examples/demo.jsonl). Explore the [thread view](docs/threads.png), [process lineage](docs/lineage.png) or [80×24 layout](docs/narrow.png).*

## Download and run

Choose the archive for your system on [GitHub Releases](https://github.com/C15C01337/rustymon/releases), extract it, then open the `rustymon` directory in a terminal.

| Platform | Archive ending | Launch |
| --- | --- | --- |
| Linux x86-64 | `linux-x86_64.tar.gz` | `./rustymon` |
| Linux ARM64 | `linux-arm64.tar.gz` | `./rustymon` |
| Windows x86-64 | `windows-x86_64.zip` | `.\rustymon.exe` in PowerShell |

Press **?** for controls and **q** to quit. To try the demo without scanning your machine, run `./rustymon --replay examples/demo.jsonl` or `.\rustymon.exe --replay examples\demo.jsonl` in PowerShell.

Each release includes a SHA-256 manifest. Compare the archive’s hash using `sha256sum` on Linux or `Get-FileHash` in PowerShell. Run `rustymon --version` to check your build. Rolling capture and direct replay searches require 0.3.0 or later.

## Explore the monitor

| Key | View | Things to try |
| --- | --- | --- |
| **1** | Processes | Sort by CPU, memory or I/O. Press **Enter** for details and **T** for threads. |
| **2** | Tree | Follow parent and child processes. Press **s** to isolate a branch. |
| **3** | Activity | Review starts, exits, resource changes and watch matches. Press **v** to revisit a sample. |
| **4** | Review | Inspect flagged processes, see why each rule matched and follow the parent chain. |
| **5** | Cores | Compare logical CPUs, find peaks and inspect the busiest processes at that point. |

Press **/** to filter the table. Try `mem>=256M age<10m` to find recently started processes using at least 256 MiB. Press **w** to watch for new matches. Use **Space** to pause and **←** or **→** to step through samples.

[Keyboard and mouse controls](docs/usage.md#keyboard-and-mouse) · [Filters and watches](docs/usage.md#filters-and-watches) · [Reading the numbers](docs/usage.md#reading-the-numbers)

## Investigate a spike

Open **5 Cores** and use **,** and **.** to move between spikes. Press **v** to see the process table at that instant, then lowercase **l** to sort by CPU increase. Process rates cover all CPUs, so the table shows likely contributors without assigning a process to a specific core.

Live rewind keeps about **30 seconds** by default (60 samples at 500 ms). The 32,768-row limit can shorten the window on busy machines. The status line shows the time retained. See [how the limits interact](docs/usage.md#how-far-back-can-i-go).

For a server, start recording in advance in a session that survives logout. Choose a private location and let RustyMon create a fresh directory for each run. In the examples below, `rustymon` is on your PATH.

```sh
rustymon --record-dir server-run --record-mib 256
```

From a second terminal, check the recorded span and jump to the most recent spike.

```sh
rustymon --replay server-run --info
rustymon --replay server-run --seek last-spike
```

The recorder rotates files as it reaches the size limit. Recordings include process names and rule findings. See the [five-minute walkthrough](docs/rewind.md) for a reproducible example and [storage guidance](docs/usage.md#single-files-and-privacy) for sensitive systems.

## Review processes and export data

Review scores help prioritize investigation. Legitimate programs can trigger rules. Check the executable and its parent before drawing conclusions. You can add local rules and exceptions in a [JSON policy](examples/rules.json).

```sh
rustymon --suspicious --filter 'risk>=70'
rustymon --rules examples/rules.json --list-rules
rustymon --once --sort rise --limit 10 --json
```

See the [rule guide](docs/rules.md) for how scores work and the [command reference](docs/usage.md#command-line) for batch output, recording and sampling options.

## Build and test

Use Rust 1.89 or newer with a native linker. Run these commands from the repository root.

```sh
cargo test --locked
cargo build --locked --release
```

The binary is `target/release/rustymon` on Linux or `target\release\rustymon.exe` on Windows. The [build guide](docs/build.md) covers toolchains, terminal tests and packaging.
