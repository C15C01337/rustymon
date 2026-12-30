use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read},
    os::unix::fs::FileExt,
    str::FromStr,
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};

use rustix::fs::RawDir;

use super::{CpuTime, Details, Sample, changed_process};
use crate::model::{Io, Key, Process, State, Thread, ThreadGroup, clean};

pub struct Collector {
    local: Reader,
    pids: Vec<u32>,
    workers: Vec<Worker>,
    dir_buffer: Vec<u8>,
    directory: Vec<(u32, u64)>,
    finished: HashMap<u32, Finished>,
    fresh: bool,
}

// A single-thread zombie cannot run again. Reuse only its terminal reading
// while both procfs directory identities remain unchanged. Recheck the stat
// file periodically as a backstop for reparenting or an unexpected inode alias.
struct Finished {
    data: Process,
    inode: u64,
    parent_inode: u64,
    until: Instant,
}

fn inode_of(directory: &[(u32, u64)], pid: u32) -> Option<u64> {
    let i = directory.binary_search_by_key(&pid, |&(id, _)| id).ok()?;
    let ino = directory[i].1;
    (ino > 1).then_some(ino)
}

impl Finished {
    fn new(p: &Process, directory: &[(u32, u64)], now: Instant) -> Option<Self> {
        if p.state != State::Zombie || p.threads != 1 || p.ppid == 0 {
            return None;
        }
        // Stagger revalidation across refreshes. Never extend it on a cache hit.
        let delay = 1_000 + u64::from(p.pid.wrapping_mul(2654435761) % 1_001);
        Some(Self {
            data: p.clone(),
            inode: inode_of(directory, p.pid)?,
            parent_inode: inode_of(directory, p.ppid)?,
            until: now + Duration::from_millis(delay),
        })
    }

    fn valid(&self, directory: &[(u32, u64)], now: Instant) -> bool {
        self.until > now
            && inode_of(directory, self.data.pid) == Some(self.inode)
            && inode_of(directory, self.data.ppid) == Some(self.parent_inode)
    }
}

// A PID always goes to the same reader, which owns its files. No locks or
// channel traffic occur per process, including when using multiple readers.
struct Reader {
    clock_ticks: u64,
    page_size: u64,
    io_enabled: bool,
    cache: HashMap<u32, Entry>,
    cache_limit: usize,
    generation: u64,
}

// An open /proc/PID/stat continues to refer to that process instance even after
// PID reuse. A failed pread evicts the pair and triggers a fresh lookup by PID.
struct Entry {
    stat: File,
    io: Option<File>,
    generation: u64,
}

impl Collector {
    pub fn new(io_enabled: bool, readers: usize, fresh: bool) -> io::Result<Self> {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit writes to an initialized, writable rlimit.
        let max_fds = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0 {
            limit.rlim_cur as usize
        } else {
            0
        };
        // Each active reader can open a stat/I/O pair even with the cache
        // disabled. Reserve room for stdio, the TUI, recorder and inspector.
        let files_per_pid = if io_enabled { 2 } else { 1 };
        let capacity = (max_fds.saturating_sub(12) / files_per_pid).max(1);
        let readers = readers.clamp(1, capacity);
        let cache_limit = (max_fds.saturating_sub(32) / 4 / files_per_pid)
            .min(4096)
            .min(capacity - readers);
        let clock_ticks = sysconf(libc::_SC_CLK_TCK)?;
        let page_size = sysconf(libc::_SC_PAGESIZE)?;
        let reader = || Reader {
            clock_ticks,
            page_size,
            io_enabled,
            cache: HashMap::new(),
            cache_limit: cache_limit / readers,
            generation: 0,
        };
        let workers = (1..readers)
            .map(|_| Worker::new(reader()))
            .collect::<io::Result<_>>()?;
        Ok(Self {
            local: reader(),
            pids: Vec::new(),
            workers,
            dir_buffer: Vec::with_capacity(32 * 1024),
            directory: Vec::new(),
            finished: HashMap::new(),
            fresh,
        })
    }

    pub fn reader_count(&self) -> usize {
        self.workers.len() + 1
    }

    pub fn sample_cpus(&mut self) -> io::Result<Sample> {
        let mut sample = Sample::default();
        let stat = fs::read_to_string("/proc/stat")?;
        let mut cpus = stat.lines().take_while(|line| line.starts_with("cpu"));
        sample.cpu = cpus
            .next()
            .and_then(parse_cpu)
            .ok_or_else(|| invalid("/proc/stat"))?;
        for line in cpus {
            let id = line[3..]
                .split_ascii_whitespace()
                .next()
                .and_then(|v| v.parse::<u32>().ok())
                .ok_or_else(|| invalid("/proc/stat CPU id"))?;
            if sample.host.core_ids.last().is_some_and(|last| *last >= id) {
                return Err(invalid("/proc/stat CPU order"));
            }
            sample.host.core_ids.push(id);
            sample
                .cores
                .push(parse_cpu(line).ok_or_else(|| invalid("/proc/stat CPU counters"))?);
        }
        Ok(sample)
    }

    pub fn sample(&mut self, thread_pid: Option<u32>) -> io::Result<Sample> {
        let mut sample = self.sample_cpus()?;
        (sample.host.memory_total, sample.host.memory_used) =
            parse_memory(&fs::read_to_string("/proc/meminfo")?)
                .ok_or_else(|| invalid("/proc/meminfo"))?;
        let uptime = fs::read_to_string("/proc/uptime")?;
        let uptime: f64 = uptime
            .split_whitespace()
            .next()
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| invalid("/proc/uptime"))?;
        sample.host.uptime_secs = uptime as u64;
        sample.host.io_enabled = self.local.io_enabled;
        let readers = self.reader_count();
        self.pids.clear();
        for worker in &mut self.workers {
            worker.batch.pids.clear();
        }
        // getdents into one reused buffer. Borrow PID bytes directly and keep
        // the directory inode from that same enumeration, without stat calls.
        self.directory.clear();
        {
            let mut dir = RawDir::new(File::open("/proc")?, self.dir_buffer.spare_capacity_mut());
            while let Some(item) = dir.next() {
                let entry = item?;
                if let Some(pid) = parse_num::<u32>(entry.file_name().to_bytes()) {
                    self.directory.push((pid, entry.ino()));
                }
            }
        }
        if !self.directory.is_sorted_by_key(|pair| pair.0) {
            self.directory.sort_unstable_by_key(|pair| pair.0);
        }
        self.directory.dedup_by_key(|pair| pair.0);
        let count = self.directory.len();
        sample.processes.reserve_exact(count);
        let now = Instant::now();
        if !self.finished.is_empty() {
            self.finished
                .retain(|_, row| row.valid(&self.directory, now));
        }
        for &(pid, _) in &self.directory {
            if let Some(row) = self.finished.get(&pid) {
                let mut p = row.data.clone();
                p.observed_at = Some(now);
                sample.processes.push(p);
                continue;
            }
            let slot = pid as usize % readers;
            if slot == 0 {
                self.pids.push(pid);
            } else {
                self.workers[slot - 1].batch.pids.push(pid);
            }
        }
        let reused = sample.processes.len();
        sample.host.cached_exits = reused as u32;
        for worker in &mut self.workers {
            worker.submit()?;
        }
        self.local.scan(&self.pids, &mut sample.processes);
        for worker in &mut self.workers {
            worker.collect(&mut sample.processes)?;
        }
        sample.host.skipped = (count - sample.processes.len()) as u32;
        if !self.fresh {
            for p in &sample.processes[reused..] {
                if self.finished.len() >= 4096 {
                    break;
                }
                if let Some(row) = Finished::new(p, &self.directory, now) {
                    self.finished.insert(p.pid, row);
                }
            }
        }
        for p in &mut sample.processes {
            p.age_secs =
                (uptime - p.start_id as f64 / self.local.clock_ticks as f64).max(0.0) as u64;
        }
        if let Some(pid) = thread_pid
            && let Some(p) = sample.processes.iter().find(|p| p.pid == pid)
        {
            sample.thread_sample = self.local.threads(p.key());
        }
        if sample.processes.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "no readable process counters in /proc",
            ));
        }
        Ok(sample)
    }
}

#[derive(Default)]
struct Batch {
    pids: Vec<u32>,
    processes: Vec<Process>,
}

struct Worker {
    input: Option<SyncSender<Batch>>,
    output: Receiver<Batch>,
    thread: Option<thread::JoinHandle<()>>,
    batch: Batch,
}

impl Worker {
    fn new(mut reader: Reader) -> io::Result<Self> {
        let (input, requests) = mpsc::sync_channel::<Batch>(1);
        let (responses, output) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("proc-reader".into())
            .spawn(move || {
                while let Ok(mut batch) = requests.recv() {
                    reader.scan(&batch.pids, &mut batch.processes);
                    if responses.send(batch).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            input: Some(input),
            output,
            thread: Some(thread),
            batch: Batch::default(),
        })
    }

    fn submit(&mut self) -> io::Result<()> {
        self.input
            .as_ref()
            .unwrap()
            .send(std::mem::take(&mut self.batch))
            .map_err(|_| io::Error::other("process reader stopped"))
    }

    fn collect(&mut self, processes: &mut Vec<Process>) -> io::Result<()> {
        self.batch = self
            .output
            .recv()
            .map_err(|_| io::Error::other("process reader stopped"))?;
        processes.append(&mut self.batch.processes);
        Ok(())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.input.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Reader {
    fn scan(&mut self, pids: &[u32], processes: &mut Vec<Process>) {
        self.generation = self.generation.wrapping_add(1);
        let mut buf = [0_u8; 4096];
        processes.extend(pids.iter().filter_map(|&pid| self.process(pid, &mut buf)));
        self.cache.retain(|_, e| e.generation == self.generation);
    }

    fn threads(&self, key: Key) -> Option<ThreadGroup> {
        let base = format!("/proc/{}", key.pid);
        let mut buf = [0; 4096];
        let leader = File::open(format!("{base}/stat")).ok()?;
        let entries = fs::read_dir(format!("{base}/task"))
            .ok()?
            .filter_map(|item| {
                let file = File::open(item.ok()?.path().join("stat")).ok()?;
                let task = read_stat(&file, &mut buf, self.clock_ticks, self.page_size)?;
                Some(Thread {
                    tid: task.pid,
                    start_id: task.start_id,
                    name: task.name,
                    state: task.state,
                    priority: task.priority,
                    cpu_time_us: task.cpu_time_us,
                    observed_at: task.observed_at,
                    cpu_percent: None,
                })
            })
            .collect();
        let checked = read_stat(&leader, &mut buf, self.clock_ticks, self.page_size)?;
        (checked.key() == key).then_some(ThreadGroup {
            pid: key.pid,
            start_id: key.start_id,
            entries,
        })
    }

    fn process(&mut self, pid: u32, buf: &mut [u8]) -> Option<Process> {
        if let Some(entry) = self.cache.get_mut(&pid) {
            if let Some(mut p) = read_stat(&entry.stat, buf, self.clock_ticks, self.page_size) {
                entry.generation = self.generation;
                // Retry denied I/O counters occasionally, staggered by PID.
                if self.io_enabled
                    && entry.io.is_none()
                    && (self.generation + u64::from(pid)) % 32 == 0
                {
                    entry.io = File::open(format!("/proc/{pid}/io")).ok();
                }
                p.io_bytes = entry.read_io(buf);
                return Some(p);
            }
            self.cache.remove(&pid);
        }

        let mut entry = Entry {
            stat: File::open(format!("/proc/{pid}/stat")).ok()?,
            io: self
                .io_enabled
                .then(|| File::open(format!("/proc/{pid}/io")).ok())
                .flatten(),
            generation: self.generation,
        };
        let mut p = read_stat(&entry.stat, buf, self.clock_ticks, self.page_size)?;
        p.io_bytes = entry.read_io(buf);
        if self.cache.len() < self.cache_limit {
            self.cache.insert(pid, entry);
        }
        Some(p)
    }
}

impl Entry {
    fn read_io(&mut self, buf: &mut [u8]) -> Option<Io> {
        let file = self.io.as_ref()?;
        let result = file.read_at(buf, 0).ok().and_then(|n| parse_io(&buf[..n]));
        if result.is_none() {
            self.io = None;
        }
        result
    }
}

fn sysconf(name: libc::c_int) -> io::Result<u64> {
    // SAFETY: only _SC_CLK_TCK and _SC_PAGESIZE constants are passed; no pointers are used.
    let n = unsafe { libc::sysconf(name) };
    if n <= 0 {
        return Err(invalid("system clock or page size"));
    }
    Ok(n as u64)
}

fn invalid(file: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("invalid data in {file}"),
    )
}

fn parse_cpu(line: &str) -> Option<CpuTime> {
    let mut values = [0_u64; 8];
    let mut count = 0;
    // guest and guest_nice are already counted in user and nice.
    for (slot, n) in values.iter_mut().zip(line.split_ascii_whitespace().skip(1)) {
        *slot = n.parse().ok()?;
        count += 1;
    }
    (count >= 4).then(|| CpuTime {
        total: values.iter().sum(),
        idle: values[3] + values[4],
    })
}

fn parse_memory(text: &str) -> Option<(u64, u64)> {
    let kib = |key| -> Option<u64> {
        text.lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_ascii_whitespace()
            .next()?
            .parse::<u64>()
            .ok()?
            .checked_mul(1024)
    };
    let total = kib("MemTotal:")?;
    let available = kib("MemAvailable:")
        .or_else(|| Some(kib("MemFree:")? + kib("Buffers:")? + kib("Cached:")?))?;
    Some((total, total.saturating_sub(available)))
}

fn parse_num<T: FromStr>(s: &[u8]) -> Option<T> {
    std::str::from_utf8(s).ok()?.parse().ok()
}

fn read_stat(file: &File, buf: &mut [u8], hz: u64, page_size: u64) -> Option<Process> {
    let n = file.read_at(buf, 0).ok()?;
    let observed_at = Instant::now();
    let mut p = parse_stat(&buf[..n], hz, page_size)?;
    p.observed_at = Some(observed_at);
    Some(p)
}

fn parse_stat(line: &[u8], hz: u64, page_size: u64) -> Option<Process> {
    // comm may contain spaces, ')' and even newlines or invalid UTF-8.
    let start = line.iter().position(|&b| b == b'(')?;
    let end = line.iter().rposition(|&b| b == b')')?;
    let pid = parse_num(line.get(..start.checked_sub(1)?)?)?;
    let name = clean(&String::from_utf8_lossy(line.get(start + 1..end)?));
    let mut fields = line.get(end + 2..)?.split(|&b| b == b' ');
    let state = match fields.next()? {
        b"R" => State::Running,
        b"S" => State::Sleeping,
        b"D" => State::Blocked,
        b"T" | b"t" => State::Stopped,
        b"Z" => State::Zombie,
        b"I" => State::Idle,
        b"X" | b"x" => State::Dead,
        b"W" => State::Waiting,
        _ => State::Unknown,
    };
    let ppid = parse_num(fields.next()?)?; // field 4
    let session = parse_num(fields.nth(1)?)?; // 6
    let user = parse_num::<u64>(fields.nth(7)?)?; // 14
    let system = parse_num::<u64>(fields.next()?)?; // 15
    let priority = parse_num(fields.nth(2)?)?; // 18
    let threads = parse_num(fields.nth(1)?)?; // 20
    let start_id = parse_num(fields.nth(1)?)?; // 22
    let virtual_bytes = parse_num(fields.next()?)?;
    let rss = parse_num::<i64>(fields.next()?)?.max(0) as u64;
    Some(Process {
        pid,
        ppid,
        name,
        state,
        session,
        priority,
        threads,
        start_id,
        virtual_bytes,
        cpu_time_us: ((u128::from(user) + u128::from(system)) * 1_000_000 / u128::from(hz)) as u64,
        rss_bytes: rss.saturating_mul(page_size),
        ..Process::default()
    })
}

fn parse_io(buf: &[u8]) -> Option<Io> {
    let mut read = None;
    for line in buf.split(|&b| b == b'\n') {
        if let Some(n) = line.strip_prefix(b"read_bytes: ") {
            read = parse_num(n);
        } else if let Some(n) = line.strip_prefix(b"write_bytes: ") {
            return Some(Io {
                read: read?,
                write: parse_num(n)?,
            });
        }
    }
    None
}

pub fn image_path(key: Key) -> Option<String> {
    let base = format!("/proc/{}", key.pid);
    let exe = fs::read_link(format!("{base}/exe")).ok()?;
    // Check after readlink so PID reuse cannot associate another task's image
    // with the original sample. Invalid UTF-8 must never match an exception.
    let stat = File::open(format!("{base}/stat")).ok()?;
    let current = read_stat(&stat, &mut [0; 4096], 1, 1)?;
    if current.key() != key {
        return None;
    }
    exe.into_os_string().into_string().ok()
}

pub fn details(key: Key) -> io::Result<Details> {
    let base = format!("/proc/{}", key.pid);
    let stat = File::open(format!("{base}/stat"))?;
    // Retain a handle to the original task and check it again after reading other files.
    let still_same = || read_stat(&stat, &mut [0; 4096], 1, 1).is_some_and(|p| p.key() == key);
    if !still_same() {
        return Err(changed_process());
    }
    let status = fs::read_to_string(format!("{base}/status")).unwrap_or_default();
    let uid = status
        .lines()
        .find_map(|s| s.strip_prefix("Uid:"))
        .and_then(|uids| uids.split_whitespace().nth(1));
    let owner = uid.map(|id| {
        let passwd = fs::read_to_string("/etc/passwd").unwrap_or_default();
        passwd
            .lines()
            .find_map(|line| {
                let mut parts = line.split(':');
                let name = parts.next()?;
                (parts.nth(1)? == id).then(|| format!("{name} ({id})"))
            })
            .unwrap_or_else(|| format!("uid {id}"))
    });
    let executable = fs::read_link(format!("{base}/exe"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let command = File::open(format!("{base}/cmdline")).ok().and_then(|file| {
        let mut bytes = Vec::new();
        file.take(16 * 1024).read_to_end(&mut bytes).ok()?;
        let cmd = String::from_utf8_lossy(&bytes)
            .trim_end_matches('\0')
            .replace('\0', " ");
        (!cmd.is_empty()).then_some(cmd)
    });
    let open_files = fs::read_dir(format!("{base}/fd")).ok().map(Iterator::count);
    if !still_same() {
        return Err(changed_process());
    }
    Ok(Details {
        owner,
        executable,
        command,
        open_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proc_stat_uses_kernel_field_numbers_and_page_size() {
        let p = parse_stat(
            b"120 (x) y\n\xff) S 4 5 6 7 8 9 10 11 12 13 14 15 16 17 -18 19 20 21 22 23 24 25",
            100,
            16_384,
        )
        .unwrap();
        assert_eq!(p.name, "x) y��");
        assert_eq!((p.pid, p.ppid, p.session), (120, 4, 6));
        assert_eq!((p.priority, p.threads, p.start_id), (-18, 20, 22));
        assert_eq!(p.cpu_time_us, 290_000);
        assert_eq!(p.virtual_bytes, 23);
        assert_eq!(p.rss_bytes, 24 * 16_384);
        for truncated in [b"".as_slice(), b"() ", b")(", b"1 (x) R 3"] {
            assert!(parse_stat(truncated, 100, 4096).is_none());
        }
    }

    #[test]
    fn avoids_double_counting_guest_and_canceled_io() {
        let cpu = parse_cpu("cpu 1 2 3 4 5 6 7 8 9 10").unwrap();
        assert_eq!((cpu.total, cpu.idle), (36, 9));
        assert_eq!(
            parse_io(b"rchar: 7\nread_bytes: 20\nwrite_bytes: 30\ncancelled_write_bytes: 5\n"),
            Some(Io {
                read: 20,
                write: 30
            })
        );
        assert_eq!(
            parse_memory("MemTotal: 1024 kB\nMemAvailable: 512 kB\n"),
            Some((1024 * 1024, 512 * 1024))
        );
    }

    #[test]
    fn terminal_readings_expire_and_check_both_inodes() {
        let directory = [(1, 11), (2, 22)];
        let now = Instant::now();
        let mut p = Process {
            pid: 2,
            ppid: 1,
            threads: 1,
            state: State::Sleeping,
            ..Process::default()
        };
        assert!(Finished::new(&p, &directory, now).is_none());
        p.state = State::Zombie;
        p.threads = 2;
        assert!(Finished::new(&p, &directory, now).is_none());
        p.threads = 1;
        let row = Finished::new(&p, &directory, now).unwrap();
        assert!(row.valid(&directory, now));
        assert!(!row.valid(&directory, now + Duration::from_secs(2)));
        assert!(!row.valid(&[(1, 11)], now));
        assert!(!row.valid(&[(1, 11), (2, 222)], now));
        assert!(!row.valid(&[(1, 111), (2, 22)], now));
        assert!(Finished::new(&p, &[(1, 11), (2, 1)], now).is_none());
    }

    #[test]
    fn uncached_collection_has_the_same_identity() {
        let mut collector = Collector::new(false, 1, false).unwrap().local;
        let pid = std::process::id();
        let p = collector.process(pid, &mut [0; 4096]).unwrap();
        assert_eq!(p.pid, pid);
        assert!(p.io_bytes.is_none());
        collector.cache_limit = 0;
        collector.cache.clear();
        assert_eq!(
            p.key(),
            collector.process(pid, &mut [0; 4096]).unwrap().key()
        );
        assert!(collector.cache.is_empty());
        assert!(details(Key { start_id: 0, pid }).is_err());
        assert!(details(p.key()).unwrap().executable.is_some());
        assert_eq!(image_path(p.key()), details(p.key()).unwrap().executable);
        assert!(
            image_path(Key {
                start_id: p.start_id + 1,
                pid: p.pid
            })
            .is_none()
        );
    }
}
