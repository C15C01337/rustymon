use std::{
    io::{self, BufWriter, IsTerminal, Write},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use crate::{
    capture::{Recorder, SeekPosition, SeekTarget, Source},
    detect::Detector,
    filter::{Filter, Watch},
    format::{age, bytes, delta, percent, points, rate, utc},
    model::{CoreSpike, Event, Frame, Host, MIB, Platform, Process, ThreadGroup},
    scanner::{Options, Request, Scanner, SpikeRule},
    ui,
    view::{Sort, View},
};
use clap::Parser;

pub const DEFAULT_INTERVAL: u64 = 500;
pub const DEFAULT_HISTORY_ROWS: u32 = 32_768;
const DEFAULT_RECORD_MIB: u32 = 256;

fn parse_ago(input: &str) -> Result<u64, &'static str> {
    const USAGE: &str = "use a positive duration such as 500ms, 30s, 3m or 1h";
    let split = input.find(|c: char| !c.is_ascii_digit()).ok_or(USAGE)?;
    let (amount, unit) = input.split_at(split);
    let scale = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        _ => return Err(USAGE),
    };
    amount
        .parse::<u64>()
        .ok()
        .and_then(|v| v.checked_mul(scale))
        .filter(|v| *v > 0)
        .ok_or(USAGE)
}

#[derive(Parser, Debug)]
#[command(
    version,
    about,
    after_help = "In the TUI press ? for controls. Redirected live output defaults to one snapshot.

Examples
  rustymon --cores
  rustymon --suspicious --filter 'risk>=50'
  rustymon --spikes --count 0 --json
  rustymon --tree --filter 'mem>64M !chrome'
  rustymon --json --count 10 -i 250
  rustymon --history 600 --history-rows 200000
  rustymon --record session.jsonl
  rustymon --replay session.jsonl --events
  rustymon --record-dir server-run --record-mib 256
  rustymon --replay server-run --info
  rustymon --replay server-run --seek last-spike
  rustymon --replay server-run --ago 3m --sort rise"
)]
pub struct Args {
    /// Refresh period in milliseconds (50–60000)
    #[arg(short, long, default_value_t = DEFAULT_INTERVAL, value_parser = clap::value_parser!(u64).range(50..=60000))]
    pub interval: u64,
    /// Filter by name, PID or expressions such as 'cpu>10 mem>50M | state:z'
    #[arg(short, long, default_value = "", value_name = "QUERY")]
    pub filter: String,
    /// Log a WATCH event each time a process starts matching this condition
    #[arg(long, value_name = "QUERY", conflicts_with_all = ["replay","bench"])]
    pub watch: Option<Watch>,
    /// Initial process ordering (CPU, or risk in review mode)
    #[arg(short, long, value_enum)]
    pub sort: Option<Sort>,
    /// Invert the sort order
    #[arg(short, long)]
    pub reverse: bool,
    /// Open the process tree
    #[arg(short, long, conflicts_with = "events")]
    pub tree: bool,
    /// Show sampled lifecycle, threshold, watch and alert events
    #[arg(short, long)]
    pub events: bool,
    /// Show only processes with rule matches, highest score first
    #[arg(long, conflicts_with_all = ["no_detect","cores","spikes","bench"])]
    pub suspicious: bool,
    /// Apply a JSON file of custom rules, disabled checks and path exceptions
    #[arg(long, value_name="FILE", conflicts_with_all = ["no_detect","replay"])]
    pub rules: Option<PathBuf>,
    /// Validate and list the active detection rules, then exit
    #[arg(long, conflicts_with_all=["no_detect","bench","replay","record"])]
    pub list_rules: bool,
    /// Omit detection and its executable path lookups
    #[arg(long, conflicts_with = "replay")]
    pub no_detect: bool,
    /// Show logical CPU load and spike markers
    #[arg(long, conflicts_with_all = ["events","tree","threads","filter"])]
    pub cores: bool,
    /// Stream only per-core spikes in batch mode
    #[arg(long, conflicts_with_all = ["cores","events","tree","threads","filter","bench"])]
    pub spikes: bool,
    /// Minimum logical CPU percent for a spike
    #[arg(long, default_value_t = SpikeRule::default().load, value_parser = clap::value_parser!(u8).range(1..=100), conflicts_with="replay")]
    pub spike_at: u8,
    /// Minimum increase in percentage points over one interval
    #[arg(long, default_value_t = SpikeRule::default().rise, value_parser = clap::value_parser!(u8).range(1..=100), conflicts_with="replay")]
    pub spike_rise: u8,
    /// Inspect one PID's threads, with CPU rates, in the TUI or batch output
    #[arg(long, value_name = "PID", conflicts_with = "events", value_parser = clap::value_parser!(u32).range(1..))]
    pub threads: Option<u32>,
    /// Recheck cached metadata on every scan, including Linux zombie counters
    #[arg(long, conflicts_with = "replay")]
    pub fresh: bool,
    /// Disable per-process I/O sampling
    #[arg(long, conflicts_with = "replay")]
    pub no_io: bool,
    /// Max Linux procfs readers, including the main reader (1–16)
    #[cfg(target_os = "linux")]
    #[arg(long, default_value_t=1, conflicts_with="replay",value_parser=clap::value_parser!(u8).range(1..=16))]
    pub workers: u8,
    /// Print one snapshot after rate warmup (two intervals for changes)
    #[arg(long, conflicts_with = "count")]
    pub once: bool,
    /// Emit the first snapshot without waiting for rate counters
    #[arg(long, conflicts_with = "replay")]
    pub instant: bool,
    /// Print N snapshots and quit (0 streams until interrupted or end of recording)
    #[arg(short = 'n', long, value_name = "N")]
    pub count: Option<u64>,
    /// Print newline-delimited JSON instead of a table
    #[arg(short, long)]
    pub json: bool,
    /// Limit batch output to N matching rows
    #[arg(short, long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub limit: Option<u32>,
    /// Save full snapshots (before filters) to a new JSONL file
    #[arg(long, value_name = "FILE", conflicts_with = "replay")]
    pub record: Option<PathBuf>,
    /// Record continuously to a new rolling directory without a TUI (use --count to stop)
    #[arg(long, value_name = "DIR", conflicts_with_all = ["record", "replay", "bench", "list_rules", "filter", "json", "events", "spikes", "cores", "suspicious", "tree", "limit", "sort", "reverse"])]
    pub record_dir: Option<PathBuf>,
    /// Maximum retained JSONL size for --record-dir, in MiB (default 256)
    #[arg(long, value_name = "MIB", requires = "record_dir", value_parser = clap::value_parser!(u32).range(1..))]
    pub record_mib: Option<u32>,
    /// Read one JSONL file or a rolling directory without inspecting this machine
    #[arg(long, value_name = "PATH")]
    pub replay: Option<PathBuf>,
    /// Report recording size and time span from its endpoints, then exit
    #[arg(long, requires = "replay", conflicts_with_all = [
        "seek", "ago", "bench", "once", "count", "events", "spikes", "cores", "suspicious",
        "tree", "threads", "filter", "sort", "reverse", "limit", "history", "history_rows",
    ])]
    pub info: bool,
    /// Open a replay paused at a matching sample. Batch output defaults to that sample only
    #[arg(long, value_enum, requires = "replay")]
    pub seek: Option<SeekTarget>,
    /// Search at or before this far back from the end of a replay (e.g. 30s, 3m, 1h)
    #[arg(long, requires = "replay", value_name = "DURATION", value_parser = parse_ago)]
    pub ago: Option<u64>,
    /// Maximum rewind snapshots (60 at 500 ms spans about 30 s, subject to --history-rows)
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u16).range(1..=600))]
    pub history: u16,
    /// Combined process, event, CPU, spike and thread rows in memory. Always keep the newest sample
    #[arg(long, default_value_t = DEFAULT_HISTORY_ROWS, value_parser = clap::value_parser!(u32).range(1..))]
    pub history_rows: u32,
    /// Use the compact TUI without continuously scrolling charts
    #[arg(long)]
    pub compact: bool,
    /// Disable TUI mouse capture to allow native terminal selection
    #[arg(long)]
    pub no_mouse: bool,
    /// Measure N consecutive warm scans with no delay or rendering
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=1000000),
          conflicts_with_all = ["record", "replay", "once", "count", "instant", "limit", "events", "tree", "threads"])]
    pub bench: Option<u32>,
}

impl Args {
    pub fn request(&self) -> Request {
        Request {
            threads: self.threads,
            watch: self.watch.clone(),
            warmup: false,
        }
    }

    pub fn run(self) -> io::Result<()> {
        if self.info
            && let Some(path) = &self.replay
        {
            let info = crate::capture::recording_info(path)?;
            let mut out = io::stdout().lock();
            if self.json {
                serde_json::to_writer(&mut out, &info)?;
                return writeln!(out);
            }
            let duration = info
                .span_ms
                .map(crate::format::span)
                .unwrap_or_else(|| "unknown (clock reversed)".into());
            writeln!(
                out,
                "Recorded span  {duration}    Size  {:.2} MiB    Files  {}",
                info.bytes as f64 / MIB as f64,
                info.files
            )?;
            return writeln!(
                out,
                "First  {}.{:03} UTC    Last  {}.{:03} UTC",
                utc(info.first_ms),
                info.first_ms % 1000,
                utc(info.last_ms),
                info.last_ms % 1000
            );
        }
        #[cfg(target_os = "linux")]
        let workers = usize::from(self.workers);
        #[cfg(windows)]
        let workers = 1;
        let filter = Filter::parse(&self.filter)
            .map_err(|s| io::Error::new(io::ErrorKind::InvalidInput, s))?;
        let batch = self.once
            || self.bench.is_some()
            || self.record_dir.is_some()
            || self.spikes
            || self.json
            || self.instant
            || self.count.is_some()
            || self.limit.is_some()
            || !io::stdout().is_terminal()
            || !io::stdin().is_terminal();
        // Interactive tabs, watches and recordings can all need the full table.
        // A standalone core stream only needs the native processor counters.
        let cores_only = batch
            && (self.cores || self.spikes)
            && self.record.is_none()
            && self.watch.is_none()
            && self.rules.is_none()
            && !self.list_rules;
        let detector = if cores_only || self.no_detect || self.replay.is_some() {
            None
        } else {
            let d = Detector::load(self.rules.as_deref(), self.fresh)?;
            if self.list_rules {
                return d.list(&mut io::stdout().lock(), self.json);
            }
            Some(d)
        };
        let prime_changes = detector.as_ref().is_some_and(Detector::needs_two_rates);
        let options = Options {
            detector,
            cores_only,
            io_enabled: !self.no_io && !cores_only,
            workers: if cores_only { 1 } else { workers },
            fresh: self.fresh,
            spike: SpikeRule {
                load: self.spike_at,
                rise: self.spike_rise,
            },
        };
        if let Some(n) = self.bench {
            return benchmark(n, options, self.json);
        }
        let view = View {
            filter,
            sort: self.sort.unwrap_or(if self.suspicious {
                Sort::Risk
            } else {
                Sort::Cpu
            }),
            suspicious: self.suspicious,
            reverse: self.reverse,
            tree: self.tree,
            ..View::default()
        };
        let mut source = Source::open(self.replay.as_deref(), options)?;
        let recorder = if let Some(dir) = &self.record_dir {
            let mib = self.record_mib.unwrap_or(DEFAULT_RECORD_MIB);
            let writer = Recorder::rolling(dir, u64::from(mib) * MIB)?;
            if io::stderr().is_terminal() {
                eprintln!("Recording up to {mib} MiB in a new directory. Ctrl+C stops recording.");
            }
            Some(writer)
        } else {
            self.record.as_deref().map(Recorder::create).transpose()?
        };
        if batch {
            self.position(&mut source, |_| false)?;
            self.batch(source, recorder, &view, prime_changes)
        } else {
            ui::run(self, source, recorder, view)
        }
    }

    pub fn position(
        &self,
        source: &mut Source,
        visit: impl FnMut(&Frame) -> bool,
    ) -> io::Result<Option<SeekPosition>> {
        if self.seek.is_none() && self.ago.is_none() {
            return Ok(None);
        }
        source
            .seek(
                self.seek.unwrap_or(SeekTarget::Latest),
                self.ago.unwrap_or(0),
                visit,
            )
            .map(Some)
    }

    fn batch(
        &self,
        mut source: Source,
        mut recorder: Option<Recorder>,
        view: &View,
        prime_changes: bool,
    ) -> io::Result<()> {
        let replay = self.replay.is_some();
        let interval = Duration::from_millis(self.interval);
        let quiet = self.record_dir.is_some();
        let stream = !self.once && (quiet || (replay && self.seek.is_none() && self.ago.is_none()));
        let count = self.count.unwrap_or(if stream { 0 } else { 1 });
        let mut output = BufWriter::new(io::stdout().lock());
        let mut emitted = 0;
        let req = self.request();
        if !replay && !self.instant {
            // One rate compares two counters. A spike compares two rates.
            let two_rates = prime_changes
                || self.spikes
                || view.sort == Sort::Rise
                || view.filter.needs_two_rates()
                || self.watch.as_ref().is_some_and(Watch::needs_two_rates);
            for _ in 0..=usize::from(two_rates) {
                let start = Instant::now();
                source.next(&Request {
                    threads: self.threads,
                    watch: None,
                    warmup: true,
                })?;
                thread::sleep(interval.saturating_sub(start.elapsed()));
            }
        }
        loop {
            let start = Instant::now();
            let Some(frame) = source.next(&req)? else {
                break;
            };
            if let Some(writer) = &mut recorder {
                writer.append(&frame)?;
            }
            if !quiet {
                self.print(&mut output, &frame, view)?;
                output.flush()?;
            }
            emitted += 1;
            if count != 0 && emitted >= count {
                break;
            }
            if !replay {
                thread::sleep(interval.saturating_sub(start.elapsed()));
            }
        }
        Ok(())
    }

    fn print_cores(&self, out: &mut impl Write, frame: &Frame, limit: usize) -> io::Result<()> {
        let host = &frame.host;
        let timestamp_ms = frame.timestamp_ms;
        if self.spikes {
            #[derive(serde::Serialize)]
            struct SpikeLine<'a> {
                timestamp_ms: u64,
                #[serde(flatten)]
                spike: &'a CoreSpike,
            }
            for spike in host.spikes.iter().take(limit) {
                if self.json {
                    serde_json::to_writer(
                        &mut *out,
                        &SpikeLine {
                            timestamp_ms,
                            spike,
                        },
                    )?;
                    writeln!(out)?;
                } else {
                    writeln!(
                        out,
                        "{} UTC  SPIKE  CPU {:>3}  {:>5.1}% → {:>5.1}%  +{:.1} pp",
                        utc(timestamp_ms),
                        spike.core,
                        spike.previous_percent,
                        spike.cpu_percent,
                        spike.rise()
                    )?;
                }
            }
        } else if self.json {
            #[derive(serde::Serialize)]
            struct CoreLine<'a> {
                timestamp_ms: u64,
                cpu_percent: Option<f32>,
                core_ids: Vec<u32>,
                cores: &'a [Option<f32>],
                spikes: Vec<&'a CoreSpike>,
            }
            let n = host.cores.len().min(limit);
            let line = CoreLine {
                timestamp_ms,
                cpu_percent: host.cpu_percent,
                core_ids: (0..n).map(|i| host.core_id(i)).collect(),
                cores: &host.cores[..n],
                spikes: host
                    .spikes
                    .iter()
                    .filter(|s| host.core_index(s.core).is_some_and(|i| i < n))
                    .collect(),
            };
            serde_json::to_writer(&mut *out, &line)?;
            writeln!(out)?;
        } else {
            writeln!(
                out,
                "{} UTC  CPU {}%  ·  {} logical CPUs",
                utc(timestamp_ms),
                percent(host.cpu_percent),
                host.cores.len()
            )?;
            for (i, &load) in host.cores.iter().take(limit).enumerate() {
                let id = host.core_id(i);
                let count = (load.unwrap_or_default() / 5.0).round() as usize;
                write!(
                    out,
                    "CPU {id:>3}   {:>5}%  {:<20}",
                    percent(load),
                    "━".repeat(count.min(20))
                )?;
                if let Some(spike) = host.spikes.iter().find(|s| s.core == id) {
                    write!(out, "  SPIKE +{:.1} pp", spike.rise())?;
                }
                writeln!(out)?;
            }
        }
        Ok(())
    }

    fn print(&self, out: &mut impl Write, frame: &Frame, view: &View) -> io::Result<()> {
        let limit = self.limit.map_or(usize::MAX, |v| v as usize);
        if self.spikes || self.cores {
            return self.print_cores(out, frame, limit);
        }
        let events = || {
            frame.events.iter().filter(|e| {
                (!view.suspicious || e.process.risk() > 0)
                    && self.threads.is_none_or(|pid| pid == e.process.pid)
                    && view
                        .filter
                        .matches(&e.process, Some(e.kind), e.process.rss_delta)
            })
        };
        let rows = if self.events {
            Vec::new()
        } else {
            view.select(frame, None, self.threads, limit)
        };
        let thread_sample = frame.thread_sample.as_ref().filter(|group| {
            rows.iter()
                .any(|r| group.belongs_to(&frame.processes[r.index]))
        });
        if self.json {
            if self.events {
                #[derive(serde::Serialize)]
                struct EventLine<'a> {
                    timestamp_ms: u64,
                    #[serde(flatten)]
                    event: &'a Event,
                }
                for event in events().take(limit) {
                    serde_json::to_writer(
                        &mut *out,
                        &EventLine {
                            timestamp_ms: frame.timestamp_ms,
                            event,
                        },
                    )?;
                    writeln!(out)?;
                }
            } else {
                #[derive(serde::Serialize)]
                struct Snapshot<'a> {
                    version: u8,
                    platform: Platform,
                    timestamp_ms: u64,
                    scan_us: u64,
                    interval_ms: u64,
                    host: &'a Host,
                    processes: Vec<&'a Process>,
                    events: Vec<&'a Event>,
                    #[serde(skip_serializing_if = "Option::is_none")]
                    thread_sample: Option<&'a ThreadGroup>,
                }
                let result = Snapshot {
                    version: frame.version,
                    platform: frame.platform,
                    timestamp_ms: frame.timestamp_ms,
                    scan_us: frame.scan_us,
                    interval_ms: frame.interval_ms,
                    host: &frame.host,
                    processes: rows.iter().map(|r| &frame.processes[r.index]).collect(),
                    events: events().take(limit).collect(),
                    thread_sample,
                };
                serde_json::to_writer(&mut *out, &result)?;
                writeln!(out)?;
            }
            return Ok(());
        }
        if self.events {
            for e in events().take(limit) {
                write!(
                    out,
                    "{} UTC  {:<6} ",
                    utc(frame.timestamp_ms),
                    e.kind.label()
                )?;
                print_process(
                    out,
                    &e.process,
                    0,
                    self.suspicious && e.new_rules.is_empty(),
                )?;
                for hit in e
                    .process
                    .findings()
                    .iter()
                    .filter(|f| e.new_rules.contains(&f.rule))
                {
                    writeln!(
                        out,
                        "      NEW  +{:<3} {:<20}  {}",
                        hit.score, hit.rule, hit.reason
                    )?;
                }
            }
            return Ok(());
        }
        writeln!(
            out,
            "RustyMon  {}  {} UTC   CPU {}%   RAM {} / {}   {} of {} processes   scan {:.2} ms",
            frame.platform.label(),
            utc(frame.timestamp_ms),
            percent(frame.host.cpu_percent),
            bytes(frame.host.memory_used),
            bytes(frame.host.memory_total),
            rows.len(),
            frame.processes.len(),
            frame.scan_us as f64 / 1000.0
        )?;
        if self.suspicious {
            if let Some(c) = &frame.host.detection {
                writeln!(
                    out,
                    "{} flagged  ·  {} checked  ·  {}/{} image paths  ·  {} rules",
                    c.flagged, c.checked, c.paths, c.checked, c.rules
                )?;
            } else {
                writeln!(out, "No detection data in this snapshot")?;
            }
        }
        writeln!(
            out,
            "{:>8} {:>8} S {:>7} {:>7} {:>7} {:>7} {:>7} {:>7} {:>5} {:>7} RISK  PROCESS",
            "PID", "PPID", "CPU%", "ΔCPU", "RSS", "ΔRSS", "READ/s", "WRITE/s", "THR", "AGE"
        )?;
        for row in &rows {
            print_process(out, &frame.processes[row.index], row.depth, self.suspicious)?;
        }
        if let Some(group) = thread_sample.filter(|_| self.threads.is_some()) {
            writeln!(out, "Threads for PID {}", group.pid)?;
            writeln!(
                out,
                "{:>8} S {:>6} {:>7} {:>9}  NAME",
                "TID", "PRI", "CPU%", "CPU TIME"
            )?;
            for t in group.ranked() {
                writeln!(
                    out,
                    "{:>8} {} {:>6} {:>7} {:>9}  {}",
                    t.tid,
                    t.state.code(),
                    t.priority,
                    percent(t.cpu_percent),
                    age(t.cpu_time_us / 1_000_000),
                    t.name
                )?;
            }
        } else if self.threads.is_some() {
            writeln!(out, "No thread data for the requested PID in this snapshot")?;
        }
        Ok(())
    }
}

fn print_process(out: &mut impl Write, p: &Process, depth: usize, explain: bool) -> io::Result<()> {
    writeln!(
        out,
        "{:>8} {:>8} {} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7} {:>5} {:>7} {:>4}  {}{}{}",
        p.pid,
        p.ppid,
        p.state.code(),
        percent(p.cpu_percent),
        points(p.cpu_delta),
        bytes(p.rss_bytes),
        delta(p.rss_delta),
        rate(p.io_bytes_per_sec.map(|io| io.read)),
        rate(p.io_bytes_per_sec.map(|io| io.write)),
        p.threads,
        age(p.age_secs),
        p.risk(),
        "  ".repeat(depth.min(32)),
        if depth > 0 { "└ " } else { "" },
        p.name
    )?;
    if explain {
        for hit in p.findings() {
            writeln!(
                out,
                "           +{:<3} {:<20}  {}",
                hit.score, hit.rule, hit.reason
            )?;
        }
    }
    Ok(())
}

fn benchmark(n: u32, options: Options, json: bool) -> io::Result<()> {
    let io_enabled = options.io_enabled;
    let cores_only = options.cores_only;
    let fresh = options.fresh;
    let detection = options.detector.is_some();
    #[cfg(windows)]
    let workers = options.workers;
    let mut scanner = Scanner::new(options)?;
    #[cfg(target_os = "linux")]
    let workers = scanner.reader_count();
    let start = Instant::now();
    let cores = scanner.next(&Request::default())?.host.cores.len();
    let cold_us = start.elapsed().as_micros() as u64;
    let mut times = Vec::with_capacity(n as usize);
    let mut total_processes = 0_u64;
    let mut skipped = 0_u64;
    let mut cached_exits = 0_u64;
    for _ in 0..n {
        let start = Instant::now();
        let frame = scanner.next(&Request::default())?;
        times.push(start.elapsed().as_secs_f64() * 1e6);
        total_processes += frame.processes.len() as u64;
        skipped += u64::from(frame.host.skipped);
        cached_exits += u64::from(frame.host.cached_exits);
    }
    times.sort_unstable_by(f64::total_cmp);
    let percentile = |p: usize| times[(times.len() * p).div_ceil(100) - 1];
    let (p50, p95, p99) = (percentile(50usize), percentile(95), percentile(99));
    let avg_us = times.iter().sum::<f64>() / f64::from(n);
    let avg_processes = total_processes as f64 / f64::from(n);
    let avg_cached = cached_exits as f64 / f64::from(n);
    let mut out = io::stdout().lock();
    if json {
        writeln!(
            out,
            "{}",
            serde_json::json!({
                "scans":n, "cores_only":cores_only, "logical_cpus":cores, "workers": workers, "io_enabled":io_enabled, "mean_processes":avg_processes,
                "skipped":skipped, "mean_cached_exits":avg_cached, "fresh":fresh, "detection":detection, "cold_us":cold_us, "mean_us":avg_us, "p50_us":p50,
                "p95_us":p95, "p99_us":p99
            })
        )
    } else {
        if cores_only {
            writeln!(out, "{n} warm scans  |  {cores} logical CPU counters only")?;
        } else {
            writeln!(
                out,
                "{n} warm scans  |  workers {workers}  |  {avg_processes:.1} processes/scan ({avg_cached:.1} cached exits)  |  I/O {}  |  detection {}  |  {skipped} skipped",
                if io_enabled { "on" } else { "off" },
                if detection { "on" } else { "off" }
            )?;
        }
        writeln!(
            out,
            "cold {cold_us} µs  |  mean {avg_us:.0} µs  |  p50 {p50:.0} µs  |  p95 {p95:.0} µs  |  p99 {p99:.0} µs"
        )
    }
}
