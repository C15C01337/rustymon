use std::{
    io,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{
    detect::Detector,
    filter::Watch,
    model::{
        CoreSpike, Event, EventKind, Frame, Host, Io, MIB, Platform, Process, ThreadGroup, VERSION,
    },
    platform::{Collector, CpuTime, Sample},
};

#[derive(Clone, Default)]
pub struct Request {
    pub threads: Option<u32>,
    pub watch: Option<Watch>,
    pub warmup: bool,
}

#[derive(Clone, Copy)]
pub struct SpikeRule {
    pub load: u8,
    pub rise: u8,
}

impl Default for SpikeRule {
    fn default() -> Self {
        Self { load: 75, rise: 30 }
    }
}

pub struct Options {
    pub io_enabled: bool,
    pub cores_only: bool,
    pub workers: usize,
    pub fresh: bool,
    pub spike: SpikeRule,
    pub detector: Option<Detector>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            io_enabled: true,
            cores_only: false,
            workers: 1,
            fresh: false,
            spike: SpikeRule::default(),
            detector: None,
        }
    }
}

/// Rate calculations use monotonic time. Wall time is strictly a display/recording label.
pub struct Scanner {
    collector: Collector,
    cores_only: bool,
    previous: Option<(Instant, Arc<Frame>)>,
    cpu: CpuTime,
    cores: Vec<CpuTime>,
    spike: SpikeRule,
    detector: Option<Detector>,
    watch: Option<Watch>,
}

impl Scanner {
    #[cfg(target_os = "linux")]
    pub fn reader_count(&self) -> usize {
        self.collector.reader_count()
    }

    pub fn new(options: Options) -> io::Result<Self> {
        Ok(Self {
            cores_only: options.cores_only,
            collector: Collector::new(options.io_enabled, options.workers, options.fresh)?,
            spike: options.spike,
            detector: options.detector,
            previous: None,
            cpu: CpuTime::default(),
            cores: Vec::new(),
            watch: None,
        })
    }

    pub fn next(&mut self, req: &Request) -> io::Result<Arc<Frame>> {
        let start = Instant::now();
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let Sample {
            mut host,
            cpu,
            cores,
            mut processes,
            mut thread_sample,
        } = if self.cores_only {
            self.collector.sample_cpus()?
        } else {
            self.collector.sample(req.threads)?
        };
        if let Some(group) = &mut thread_sample {
            group.entries.sort_unstable_by_key(|t| t.tid);
        }
        if !processes.is_sorted_by_key(|p| p.pid) {
            processes.sort_unstable_by_key(|p| p.pid);
        }
        processes.dedup_by_key(|p| p.pid);
        let mut events = Vec::new();
        let mut interval = Duration::ZERO;
        host.cores.resize(cores.len(), None);
        if let Some((then, before)) = &self.previous {
            interval = start.duration_since(*then);
            host.cpu_percent = utilization(cpu, self.cpu);
            core_rates(&mut host, &cores, &before.host, &self.cores, self.spike);
            if let (Some(group), Some(old)) = (&mut thread_sample, &before.thread_sample) {
                thread_rates(group, old, interval);
            }
            events = compare(&mut processes, &before.processes, interval);
        }
        let mut frame = Frame {
            version: VERSION,
            platform: Platform::NATIVE,
            timestamp_ms,
            interval_ms: interval.as_millis() as u64,
            scan_us: 0,
            host,
            processes,
            events,
            thread_sample,
        };
        // The hidden batch warmup establishes rate counters only. Windows
        // and Linux both emit existing rule hits on the first visible sample.
        if !req.warmup
            && let Some(detector) = &mut self.detector
        {
            detector.evaluate(&mut frame, self.previous.as_ref().map(|(_, f)| f.as_ref()));
        }
        if let Some(watch) = &req.watch {
            let continuing = self.watch.as_ref().is_some_and(|old| watch.same_rule(old));
            let old = self
                .previous
                .as_ref()
                .filter(|_| continuing)
                .map(|(_, f)| f.as_ref());
            watch_events(&mut frame.events, &frame.processes, old, watch);
        }
        self.watch = req.watch.clone();
        self.cpu = cpu;
        self.cores = cores;
        frame.scan_us = start.elapsed().as_micros() as u64;
        let frame = Arc::new(frame);
        self.previous = Some((start, Arc::clone(&frame)));
        Ok(frame)
    }
}

// Align by OS ID, not by vector position. A CPU returning from hot-unplug
// needs two fresh counters, and a spike needs two consecutive percentages.
fn core_rates(
    host: &mut Host,
    cores: &[CpuTime],
    previous: &Host,
    old: &[CpuTime],
    rule: SpikeRule,
) {
    for (i, &counter) in cores.iter().enumerate() {
        let core = host.core_id(i);
        let Some(j) = previous.core_index(core) else {
            continue;
        };
        let load = utilization(counter, old[j]);
        host.cores[i] = load;
        if let (Some(cpu_percent), Some(previous_percent)) = (load, previous.load(core))
            && cpu_percent >= f32::from(rule.load)
            && cpu_percent - previous_percent >= f32::from(rule.rise)
        {
            host.spikes.push(CoreSpike {
                core,
                previous_percent,
                cpu_percent,
            });
        }
    }
}

fn watch_events(
    events: &mut Vec<Event>,
    current: &[Process],
    previous: Option<&Frame>,
    watch: &Watch,
) {
    for p in current {
        if watch.matches(p)
            && !previous
                .and_then(|f| f.lookup(p.key()))
                .is_some_and(|old| watch.matches(old))
        {
            events.push(Event::new(EventKind::Watch, p.clone()));
        }
    }
}

fn thread_rates(group: &mut ThreadGroup, previous: &ThreadGroup, interval: Duration) {
    if group.pid != previous.pid || group.start_id != previous.start_id {
        return;
    }
    for t in &mut group.entries {
        if let Ok(index) = previous.entries.binary_search_by_key(&t.tid, |old| old.tid) {
            let old = &previous.entries[index];
            let secs = elapsed(t.observed_at, old.observed_at, interval);
            if t.start_id == old.start_id && secs > 0.0 {
                t.cpu_percent = t
                    .cpu_time_us
                    .checked_sub(old.cpu_time_us)
                    .map(|us| (us as f64 / (secs * 10_000.0)) as f32);
            }
        }
    }
}

// Windows returns the table in one query. Linux readers timestamp individual
// tasks to account for changing scan times and scheduling delays.
fn elapsed(now: Option<Instant>, before: Option<Instant>, interval: Duration) -> f64 {
    now.zip(before)
        .map_or(interval, |(a, b)| a.saturating_duration_since(b))
        .as_secs_f64()
}

fn utilization(now: CpuTime, old: CpuTime) -> Option<f32> {
    let elapsed = now.total.checked_sub(old.total)?;
    let idle = now.idle.checked_sub(old.idle)?;
    (elapsed > 0).then(|| (100.0 * elapsed.saturating_sub(idle) as f64 / elapsed as f64) as f32)
}

// Merge the two PID-ordered streams in linear time, without allocating a map per scan.
fn compare(current: &mut [Process], mut previous: &[Process], interval: Duration) -> Vec<Event> {
    let mut events = Vec::new();
    let mut emit = |kind, p: &Process| events.push(Event::new(kind, p.clone()));
    for p in current {
        while let Some(old) = previous.first() {
            if old.pid > p.pid || old.key() == p.key() {
                break;
            }
            emit(EventKind::Gone, old);
            previous = &previous[1..];
        }
        let Some(old) = previous.first().filter(|old| old.key() == p.key()) else {
            emit(EventKind::Seen, p);
            continue;
        };
        previous = &previous[1..];
        p.rss_delta = Some(p.growth(old));
        let secs = elapsed(p.observed_at, old.observed_at, interval);
        if secs > 0.0 {
            p.cpu_percent = p
                .cpu_time_us
                .checked_sub(old.cpu_time_us)
                .map(|us| (us as f64 / (secs * 10_000.0)) as f32);
            p.cpu_delta = p
                .cpu_percent
                .zip(old.cpu_percent)
                .map(|(new, last)| new - last);
            p.io_bytes_per_sec = p.io_bytes.zip(old.io_bytes).and_then(|(now, prev)| {
                Some(Io {
                    read: (now.read.checked_sub(prev.read)? as f64 / secs).round() as u64,
                    write: (now.write.checked_sub(prev.write)? as f64 / secs).round() as u64,
                })
            });
        }
        if p.name != old.name {
            emit(EventKind::Renamed, p);
        }
        if p.cpu_percent.is_some_and(|v| v >= 80.0) && old.cpu_percent.unwrap_or_default() < 80.0 {
            emit(EventKind::Cpu, p);
        }
        if p.rss_delta.is_some_and(|d| d >= (16 * MIB) as i64) {
            emit(EventKind::Growth, p);
        }
        let heavy_io = |v: Option<Io>| v.is_some_and(|io| io.total() >= 10 * MIB);
        if heavy_io(p.io_bytes_per_sec) && !heavy_io(old.io_bytes_per_sec) {
            emit(EventKind::Io, p);
        }
    }
    for p in previous {
        emit(EventKind::Gone, p);
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spikes_require_two_adjacent_rates_for_the_same_logical_cpu() {
        let before = Host {
            core_ids: vec![0, 2, 3, 4, 6],
            cores: vec![Some(10.0), Some(45.0), Some(92.0), None, Some(2.0)],
            ..Host::default()
        };
        let mut now = Host {
            core_ids: vec![1, 2, 3, 4, 6],
            cores: vec![None; 5],
            ..Host::default()
        };
        let old = [CpuTime::default(); 5];
        let counters = [0, 25, 0, 0, 32].map(|idle| CpuTime { total: 100, idle });
        core_rates(&mut now, &counters, &before, &old, SpikeRule::default());
        assert_eq!(
            now.cores,
            [None, Some(75.0), Some(100.0), Some(100.0), Some(68.0)]
        );
        assert_eq!(now.spikes.len(), 1);
        assert_eq!(now.spikes[0].core, 2);
        assert_eq!(now.spikes[0].rise(), 30.0);
        assert_eq!(now.load(0), None);
        assert_eq!(now.load(6), Some(68.0));
        let legacy = Host {
            cores: vec![Some(55.0)],
            ..Host::default()
        };
        assert_eq!(legacy.load(0), Some(55.0));
    }

    #[test]
    fn watches_only_emit_on_entry_or_new_identity() {
        let rule: Watch = "mem>=2M".parse().unwrap();
        let frame = crate::model::fixture(&[(1, 0), (2, 0), (3, 0)]);
        let mut events = Vec::new();
        watch_events(&mut events, &frame.processes, None, &rule);
        assert_eq!(events.len(), 2);
        events.clear();
        watch_events(&mut events, &frame.processes, Some(&frame), &rule);
        assert!(events.is_empty());
        let mut next = frame.clone();
        next.processes[2].start_id += 1;
        next.processes[0].rss_bytes += MIB;
        watch_events(&mut events, &next.processes, Some(&frame), &rule);
        assert_eq!(
            events.iter().map(|e| e.process.pid).collect::<Vec<_>>(),
            [1, 3]
        );
        assert!("event:gone".parse::<Watch>().is_err());
        assert!("".parse::<Watch>().is_err());
    }

    fn process(pid: u32, start_id: u64) -> Process {
        Process {
            pid,
            start_id,
            ..Process::default()
        }
    }

    #[test]
    fn detects_reuse_and_merges_additions_and_exits() {
        let before = [process(1, 1), process(3, 1), process(4, 1), process(5, 2)];
        let mut after = [process(2, 1), process(3, 1), process(4, 2)];
        let events = compare(&mut after, &before, Duration::from_secs(1));
        use EventKind::*;
        assert_eq!(
            events
                .iter()
                .map(|e| (e.kind, e.process.pid))
                .collect::<Vec<_>>(),
            [(Gone, 1), (Seen, 2), (Gone, 4), (Seen, 4), (Gone, 5)]
        );
        assert_eq!(after[1].cpu_percent, Some(0.0));
        assert_eq!(after[2].cpu_percent, None);
        assert_eq!(after[2].rss_delta, None);
    }

    #[test]
    fn computes_actual_rates_and_suppresses_repeat_alerts() {
        let mut old = process(1, 2);
        old.io_bytes = Some(Io { read: 1, write: 2 });
        let mut new = old.clone();
        new.cpu_time_us = 750_000;
        new.rss_bytes = 20 * MIB;
        new.io_bytes = Some(Io {
            read: 11,
            write: 6 * MIB + 2,
        });
        let mut after = [new];
        let alerts = compare(&mut after, &[old], Duration::from_millis(500));
        assert_eq!(
            after[0].io_bytes_per_sec,
            Some(Io {
                read: 20,
                write: 12 * MIB
            })
        );
        assert_eq!(after[0].cpu_percent, Some(150.0));
        assert_eq!(alerts.len(), 3);
        let mut next = [process(1, 2)];
        next[0].cpu_time_us = 1_500_000;
        next[0].io_bytes = Some(Io {
            read: 11,
            write: 12 * MIB + 2,
        });
        assert!(compare(&mut next, &after, Duration::from_millis(500)).is_empty());
        assert_eq!(next[0].rss_delta, Some(-20 * MIB as i64));
    }

    #[test]
    fn rates_use_each_tasks_read_time_even_when_scans_vary_in_duration() {
        let start = Instant::now();
        let mut old = process(1, 1);
        old.observed_at = Some(start);
        old.io_bytes = Some(Io::default());
        let mut current = [old.clone()];
        current[0].observed_at = Some(start + Duration::from_millis(200));
        current[0].cpu_time_us = 100_000;
        current[0].io_bytes = Some(Io {
            read: 200,
            write: 100,
        });
        let events = compare(&mut current, &[old], Duration::from_millis(100));
        assert!(events.is_empty());
        assert_eq!(current[0].cpu_percent, Some(50.0));
        assert_eq!(
            current[0].io_bytes_per_sec,
            Some(Io {
                read: 1000,
                write: 500
            })
        );
        assert!(
            !serde_json::to_string(&current[0])
                .unwrap()
                .contains("observed_at")
        );
    }

    #[test]
    fn process_rise_needs_two_rates_for_one_identity() {
        let t = Duration::from_secs(1);
        let first = process(7, 1);
        let mut second = [Process {
            cpu_time_us: 100_000,
            ..process(7, 1)
        }];
        compare(&mut second, &[first], t);
        assert_eq!(second[0].cpu_delta, None);
        let mut third = [Process {
            cpu_time_us: 1_200_000,
            ..process(7, 1)
        }];
        compare(&mut third, &second, t);
        assert_eq!(third[0].cpu_delta, Some(100.0));
        assert!("rise>=90pp".parse::<Watch>().unwrap().matches(&third[0]));
        let mut fourth = [Process {
            cpu_time_us: 1_400_000,
            ..process(7, 1)
        }];
        compare(&mut fourth, &third, t);
        assert_eq!(fourth[0].cpu_delta, Some(-90.0));
        let mut reset = [process(7, 2)];
        compare(&mut reset, &fourth, t);
        assert_eq!(reset[0].cpu_delta, None);
    }

    #[test]
    fn resets_do_not_produce_spikes() {
        let old = Process {
            cpu_time_us: 100,
            io_bytes: Some(Io { read: 1, write: 1 }),
            ..process(1, 2)
        };
        let mut new = [Process {
            io_bytes: Some(Io::default()),
            ..process(1, 2)
        }];
        assert!(compare(&mut new, &[old], Duration::from_millis(50)).is_empty());
        assert!(new[0].cpu_percent.is_none());
        assert!(new[0].io_bytes_per_sec.is_none());
        assert_eq!(
            utilization(
                CpuTime {
                    total: 200,
                    idle: 65
                },
                CpuTime {
                    total: 100,
                    idle: 40
                }
            ),
            Some(75.0)
        );
        assert!(utilization(CpuTime::default(), CpuTime::default()).is_none());
    }
}

#[cfg(test)]
mod thread_tests {
    use super::*;
    use crate::model::Thread;

    #[test]
    fn rates_require_both_thread_and_process_identity() {
        let old = ThreadGroup {
            pid: 12,
            start_id: 8,
            entries: vec![
                Thread {
                    tid: 1,
                    start_id: 1,
                    cpu_time_us: 50_000,
                    ..Thread::default()
                },
                Thread {
                    tid: 2,
                    start_id: 1,
                    cpu_time_us: 60_000,
                    ..Thread::default()
                },
            ],
        };
        let mut now = old.clone();
        now.entries[0].cpu_time_us += 250_000;
        now.entries[1].start_id = 2;
        thread_rates(&mut now, &old, Duration::from_millis(500));
        assert_eq!(now.entries[0].cpu_percent, Some(50.0));
        assert_eq!(now.entries[1].cpu_percent, None);
        let mut replaced = old.clone();
        replaced.start_id += 1;
        thread_rates(&mut replaced, &old, Duration::from_secs(1));
        assert!(replaced.entries.iter().all(|t| t.cpu_percent.is_none()));
    }

    #[test]
    fn live_subprocess_appearance_and_removal_are_observed() {
        use std::process::{Command, Stdio};
        let mut scanner = Scanner::new(Options {
            io_enabled: false,
            ..Options::default()
        })
        .unwrap();
        scanner.next(&Request::default()).unwrap();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "scanner::thread_tests::wait_for_parent"])
            .env("RUSTYMON_TEST_WAIT", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let running = scanner.next(&Request::default()).unwrap();
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        let after = scanner.next(&Request::default()).unwrap();
        let key = running.by_pid(pid).unwrap().key();
        assert!(
            running
                .events
                .iter()
                .any(|e| e.kind == EventKind::Seen && e.process.key() == key)
        );
        assert!(
            after
                .events
                .iter()
                .any(|e| e.kind == EventKind::Gone && e.process.key() == key)
        );
    }

    #[test]
    fn wait_for_parent() {
        if std::env::var_os("RUSTYMON_TEST_WAIT").is_some() {
            let mut text = String::new();
            std::io::stdin().read_line(&mut text).unwrap();
        }
    }
}
