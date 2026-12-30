//! Snapshot format shared by native collectors, the UI and JSONL recordings.
use compact_str::CompactString;
use serde::{Deserialize, Serialize};
use std::time::Instant;

pub const VERSION: u8 = 2;
pub const MIB: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Linux,
    Windows,
}

impl Platform {
    pub const NATIVE: Self = if cfg!(windows) {
        Self::Windows
    } else {
        Self::Linux
    };

    pub fn label(self) -> &'static str {
        match self {
            Self::Linux => "Linux",
            Self::Windows => "Windows",
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Running,
    Ready,
    Sleeping,
    Waiting,
    Blocked,
    Stopped,
    Zombie,
    Idle,
    Dead,
    #[default]
    Unknown,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Ready => "ready",
            Self::Sleeping => "sleeping",
            Self::Waiting => "waiting",
            Self::Blocked => "blocked",
            Self::Stopped => "stopped",
            Self::Zombie => "zombie",
            Self::Idle => "idle",
            Self::Dead => "dead",
            Self::Unknown => "unknown",
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Running => "R",
            Self::Ready => "Q",
            Self::Sleeping => "S",
            Self::Waiting => "W",
            Self::Blocked => "D",
            Self::Stopped => "T",
            Self::Zombie => "Z",
            Self::Idle => "I",
            Self::Dead => "X",
            Self::Unknown => "?",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Io {
    pub read: u64,
    pub write: u64,
}

impl Io {
    pub fn total(self) -> u64 {
        self.read.saturating_add(self.write)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Key {
    pub pid: u32,
    pub start_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub rule: CompactString,
    pub score: u8,
    pub reason: CompactString,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assessment {
    pub score: u8,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Coverage {
    pub checked: u32,
    pub paths: u32,
    pub cached: u32,
    pub flagged: u32,
    pub rules: u32,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Process {
    pub pid: u32,
    // Opaque creation stamp. Linux uses clock ticks since boot, Windows uses FILETIME.
    pub start_id: u64,
    pub ppid: u32,
    pub name: CompactString,
    pub state: State,
    pub threads: u32,
    pub priority: i32,
    pub session: u32,
    pub age_secs: u64,
    pub cpu_time_us: u64,
    /// Live timing only. On Linux, processes near the end of a scan can be
    /// observed significantly later than those at the beginning.
    #[serde(skip)]
    pub observed_at: Option<Instant>,
    pub rss_bytes: u64,
    pub virtual_bytes: u64,
    pub io_bytes: Option<Io>,
    pub handles: Option<u32>,
    // A missing value indicates a first observation, a reset or an inaccessible counter.
    pub cpu_percent: Option<f32>,
    /// Difference between adjacent process rates, in percentage points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_delta: Option<f32>,
    pub rss_delta: Option<i64>,
    pub io_bytes_per_sec: Option<Io>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assessment: Option<Box<Assessment>>,
}

impl Process {
    pub fn risk(&self) -> u8 {
        self.assessment.as_ref().map_or(0, |a| a.score)
    }

    pub fn findings(&self) -> &[Finding] {
        self.assessment
            .as_ref()
            .map_or(&[], |a| a.findings.as_slice())
    }

    pub fn key(&self) -> Key {
        Key {
            pid: self.pid,
            start_id: self.start_id,
        }
    }

    pub fn growth(&self, previous: &Self) -> i64 {
        (self.rss_bytes as i128 - previous.rss_bytes as i128)
            .clamp(i64::MIN as i128, i64::MAX as i128) as i64
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventKind {
    Seen,
    Gone,
    Renamed,
    Watch,
    Alert,
    Cpu,
    Growth,
    Io,
}

impl EventKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Seen => "SEEN",
            Self::Gone => "GONE",
            Self::Renamed => "RENAME",
            Self::Watch => "WATCH",
            Self::Alert => "ALERT",
            Self::Cpu => "CPU",
            Self::Growth => "GROW",
            Self::Io => "I/O",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub kind: EventKind,
    pub process: Process,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new_rules: Vec<CompactString>,
}

impl Event {
    pub fn new(kind: EventKind, process: Process) -> Self {
        Self {
            kind,
            process,
            new_rules: Vec::new(),
        }
    }

    pub fn trigger(&self) -> Option<&Finding> {
        self.process
            .findings()
            .iter()
            .find(|f| self.new_rules.contains(&f.rule))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CoreSpike {
    pub core: u32,
    pub previous_percent: f32,
    pub cpu_percent: f32,
}

impl CoreSpike {
    pub fn rise(self) -> f32 {
        self.cpu_percent - self.previous_percent
    }
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct Host {
    pub cpu_percent: Option<f32>,
    pub cores: Vec<Option<f32>>,
    /// Logical processor IDs can have holes when Linux CPUs go offline.
    /// Older recordings omit IDs and use array offsets instead.
    #[serde(default)]
    pub core_ids: Vec<u32>,
    #[serde(default)]
    pub spikes: Vec<CoreSpike>,
    pub memory_used: u64,
    pub memory_total: u64,
    pub uptime_secs: u64,
    pub skipped: u32,
    /// Finished tasks reused after validating the process and parent directories.
    #[serde(default)]
    pub cached_exits: u32,
    pub io_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detection: Option<Coverage>,
}

impl Host {
    pub fn core_id(&self, i: usize) -> u32 {
        self.core_ids.get(i).copied().unwrap_or(i as u32)
    }

    pub fn core_index(&self, id: u32) -> Option<usize> {
        let i = id as usize;
        if i < self.cores.len() && self.core_id(i) == id {
            Some(i)
        } else {
            self.core_ids.binary_search(&id).ok()
        }
    }

    pub fn spiked(&self, id: u32) -> bool {
        self.spikes.binary_search_by_key(&id, |s| s.core).is_ok()
    }

    pub fn load(&self, id: u32) -> Option<f32> {
        self.cores.get(self.core_index(id)?).copied().flatten()
    }
}

/// Collected only for an explicitly selected PID. Thread IDs can also be reused.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThreadGroup {
    pub pid: u32,
    pub start_id: u64,
    pub entries: Vec<Thread>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Thread {
    pub tid: u32,
    pub start_id: u64,
    pub name: CompactString,
    pub state: State,
    pub priority: i32,
    pub cpu_time_us: u64,
    #[serde(skip)]
    pub observed_at: Option<Instant>,
    pub cpu_percent: Option<f32>,
}

impl ThreadGroup {
    pub fn belongs_to(&self, p: &Process) -> bool {
        self.pid == p.pid && self.start_id == p.start_id
    }

    pub fn ranked(&self) -> Vec<&Thread> {
        let mut threads: Vec<_> = self.entries.iter().collect();
        threads.sort_unstable_by(|a, b| {
            b.cpu_percent
                .unwrap_or(-1.0)
                .total_cmp(&a.cpu_percent.unwrap_or(-1.0))
                .then_with(|| b.cpu_time_us.cmp(&a.cpu_time_us))
                .then_with(|| a.tid.cmp(&b.tid))
        });
        threads
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Frame {
    pub version: u8,
    pub platform: Platform,
    pub timestamp_ms: u64,
    pub interval_ms: u64,
    pub scan_us: u64,
    pub host: Host,
    // Always sorted by PID in memory, independent of the current presentation order.
    pub processes: Vec<Process>,
    pub events: Vec<Event>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_sample: Option<ThreadGroup>,
}

impl Frame {
    pub fn by_pid(&self, pid: u32) -> Option<&Process> {
        self.processes
            .binary_search_by_key(&pid, |p| p.pid)
            .ok()
            .map(|i| &self.processes[i])
    }

    pub fn lookup(&self, key: Key) -> Option<&Process> {
        self.by_pid(key.pid).filter(|p| p.start_id == key.start_id)
    }

    pub fn parent(&self, p: &Process) -> Option<&Process> {
        self.parent_index(p).map(|i| &self.processes[i])
    }

    pub fn parent_index(&self, p: &Process) -> Option<usize> {
        // A Windows parent may have exited and its PID may already be in use again.
        if p.ppid == 0 || p.pid == p.ppid {
            return None;
        }
        self.processes
            .binary_search_by_key(&p.ppid, |parent| parent.pid)
            .ok()
            .filter(|&index| self.processes[index].start_id <= p.start_id)
    }
}

/// Prevent an untrusted process name, command line or capture from controlling the terminal.
pub fn clean(s: &str) -> CompactString {
    fn unsafe_char(c: char) -> bool {
        c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }
    if s.contains(unsafe_char) {
        s.chars()
            .map(|c| if unsafe_char(c) { '�' } else { c })
            .collect()
    } else {
        CompactString::new(s)
    }
}

#[cfg(test)]
pub fn fixture(pairs: &[(u32, u32)]) -> Frame {
    Frame {
        version: VERSION,
        platform: Platform::NATIVE,
        timestamp_ms: 1_700_000_000_000,
        interval_ms: 500,
        scan_us: 1200,
        host: Host {
            memory_total: 8 * 1024 * MIB,
            memory_used: 2 * 1024 * MIB,
            cpu_percent: Some(42.0),
            cores: vec![Some(42.0); 4],
            io_enabled: true,
            ..Host::default()
        },
        processes: pairs
            .iter()
            .map(|&(pid, ppid)| Process {
                name: format!("task-{pid}").into(),
                pid,
                ppid,
                start_id: 1,
                cpu_percent: Some(pid as f32),
                rss_bytes: u64::from(pid) * MIB,
                threads: 1,
                ..Process::default()
            })
            .collect(),
        events: Vec::new(),
        thread_sample: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutralizes_terminal_and_bidi_controls() {
        assert_eq!(clean("a\x1b[2J\r\n中\u{202e}"), "a�[2J��中�");
    }
}
