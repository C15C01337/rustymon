# Changelog

## [0.3.0](https://github.com/C15C01337/rustymon/tree/v0.3.0) · 2026-12-31

### Terminal history

- The status line shows the time between the oldest and newest retained samples. A `row cap` warning explains when the size of the process table shortens that window.
- Set `--history-rows` independently of `--history`. Defaults remain 60 snapshots and 32,768 rows.
- CPU charts preserve short spikes when several samples share a column. Click the column to inspect the sample it represents.

### Recording and replay

- Record continuously without a terminal using `--record-dir`. The recorder rotates files within a per-session disk budget, configurable with `--record-mib` and set to 256 MiB by default.
- Check recording size and time coverage with `--replay PATH --info`. Jump to the latest spike, alert or watch match with `--seek`, or move back from the end with `--ago`.
- Replay now reads backwards to load the history around a selected sample. It stops when it reaches the row budget and shares unchanged process data between adjacent samples.
- Existing single-file recordings still replay. Try the [five-minute example](docs/rewind.md) included in the binary packages.

## [0.2.0](https://github.com/C15C01337/rustymon/releases/tag/v0.2.0) · 2026-12-30

### CPU investigations

- The dashboard starts with one history per logical CPU, marks spikes and adapts to narrow terminals. **5** opens a dedicated view with current, average and peak load, changes in percentage points and a recent spike list.
- Jump to a peak with **Enter** or move between spikes with **,** and **.**. Open the same sample's process table with **v** and sort by CPU change with **l**.
- Tune thresholds with `--spike-at` and `--spike-rise`. Stream counters with `--cores --json` or only matching spikes with `--spikes --json`. Standalone streams skip the process table.

### Local process review

- **4 Review** ranks flagged processes by score. Inspect the individual findings, ancestor chain and image coverage. Press **v** to open the parent branch even if no other process in the branch is flagged.
- Filter on `suspicious`, `risk` and `rule`. Press **A** for alert history. The stream reports newly triggered rule IDs when an existing finding gains another match.
- [Local policies](docs/rules.md) support exact path exceptions, custom conditions and consecutive samples. Use `--list-rules` to check a configuration, `--no-detect` to skip evaluation and `--fresh` to refresh cached data each sample.

### Performance and compatibility

- Linux enumerates procfs with a reusable buffer. It can reuse terminal counters for single-thread zombies briefly after checking the process and parent directory identities. Live process counters are still sampled each time.
- The detector caches image-based match results without keeping the path. The compact dashboard (**H** or `--compact`) reduces terminal output while retaining history.
- JSONL version 2 adds logical CPU IDs, spikes, process CPU changes, rule coverage and optional findings. Version 1 recordings still replay. Older readers may reject the new format.
- Added [measurements](docs/performance.md), a reproducible demo, a sample policy, release packaging and an [MIT license](LICENSE).

## 0.1.0

Initial monitor with process and thread views, process trees, filters, watches, memory baselines, snapshots, JSONL recording and replay for Linux and Windows.
