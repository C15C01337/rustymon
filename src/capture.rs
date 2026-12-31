//! Stream newline-delimited snapshots, keeping replay input bounded per frame.
mod rolling;
mod seek;

pub use seek::{SeekPosition, SeekTarget};

use std::{
    collections::VecDeque,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
    sync::Arc,
};

use crate::{
    model::{Frame, VERSION, clean},
    scanner::{Options, Request, Scanner},
};

const MAX_LINE: u64 = 64 * 1024 * 1024;

#[derive(serde::Serialize)]
pub struct RecordingInfo {
    pub files: usize,
    pub bytes: u64,
    pub first_ms: u64,
    pub last_ms: u64,
    pub span_ms: Option<u64>,
}

/// Use the same frozen set of files as a replay. Only the endpoints need to
/// be read, regardless of the number of samples in between.
pub fn recording_info(path: &Path) -> io::Result<RecordingInfo> {
    let mut replay = Replay::open(path)?;
    let files = replay.files.len();
    let mut bytes = 0u64;
    for (_, len) in &replay.files {
        if *len == u64::MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "recording info requires regular files",
            ));
        }
        bytes = bytes
            .checked_add(*len)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "recording size overflow"))?;
    }
    let (file, length) = replay
        .files
        .iter_mut()
        .find(|(_, len)| *len > 0)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "no complete samples in recording",
            )
        })?;
    let first_ms = {
        let mut line = Vec::new();
        BufReader::new(file.take((*length).min(MAX_LINE + 1))).read_until(b'\n', &mut line)?;
        decode(&line, &"first sample")?.timestamp_ms
    };
    let (end, _) = seek::locate(&mut replay.files, SeekTarget::Latest, 0, |_| false)?;
    let last_ms = end.newest_ms;
    Ok(RecordingInfo {
        files,
        bytes,
        first_ms,
        last_ms,
        span_ms: last_ms.checked_sub(first_ms),
    })
}

pub enum Source {
    Live(Box<Scanner>),
    Replay(Replay),
}

impl Source {
    pub fn open(replay: Option<&Path>, options: Options) -> io::Result<Self> {
        match replay {
            Some(path) => Ok(Self::Replay(Replay::open(path)?)),
            None => Ok(Self::Live(Box::new(Scanner::new(options)?))),
        }
    }

    /// Position a replay at the match. Visit it and earlier snapshots, newest
    /// first, until the caller has enough context. Next returns the match.
    pub fn seek(
        &mut self,
        target: SeekTarget,
        ago_ms: u64,
        visit: impl FnMut(&Frame) -> bool,
    ) -> io::Result<SeekPosition> {
        match self {
            Self::Replay(r) if r.reader.is_none() && r.number == 0 && r.pending.is_none() => {
                let (position, frame) = seek::locate(&mut r.files, target, ago_ms, visit)?;
                r.pending = Some(Arc::new(frame));
                Ok(position)
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seeking needs a new replay",
            )),
        }
    }

    pub fn next(&mut self, req: &Request) -> io::Result<Option<Arc<Frame>>> {
        match self {
            Self::Live(scanner) => scanner.next(req).map(Some),
            Self::Replay(reader) => reader.next(),
        }
    }
}

pub struct Replay {
    files: VecDeque<(File, u64)>,
    reader: Option<BufReader<io::Take<File>>>,
    line: Vec<u8>,
    number: u64,
    pending: Option<Arc<Frame>>,
}

impl Replay {
    fn open(path: &Path) -> io::Result<Self> {
        let files = if path.is_dir() {
            let mut parts = rolling::snapshot(path)?;
            if let Some((file, end)) = parts.last_mut() {
                // A writer can be in the middle of its final line.
                *end = seek::complete_length(file, *end)?;
            }
            parts.into()
        } else {
            let file = File::open(path)?;
            let meta = file.metadata()?;
            let end = if meta.is_file() { meta.len() } else { u64::MAX };
            VecDeque::from([(file, end)])
        };
        Ok(Self {
            files,
            reader: None,
            line: Vec::new(),
            number: 0,
            pending: None,
        })
    }

    fn next(&mut self) -> io::Result<Option<Arc<Frame>>> {
        if let Some(frame) = self.pending.take() {
            self.number += 1;
            return Ok(Some(frame));
        }
        self.line.clear();
        loop {
            if self.reader.is_none() {
                let Some((file, length)) = self.files.pop_front() else {
                    return if self.number == 0 {
                        Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "empty recording",
                        ))
                    } else {
                        Ok(None)
                    };
                };
                self.reader = Some(BufReader::new(file.take(length)));
            }
            let reader = self.reader.as_mut().unwrap();
            let n = reader
                .take(MAX_LINE + 1)
                .read_until(b'\n', &mut self.line)?;
            if n > 0 {
                break;
            }
            self.reader = None;
        }
        self.number += 1;
        let frame = decode(&self.line, &format_args!("line {}", self.number))?;
        Ok(Some(Arc::new(frame)))
    }
}

fn decode(line: &[u8], location: &dyn std::fmt::Display) -> io::Result<Frame> {
    let invalid = |why: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("recording {location}: {why}"),
        )
    };
    if line.len() as u64 > MAX_LINE {
        return Err(invalid("frame exceeds 64 MiB"));
    }
    let mut frame: Frame =
        serde_json::from_slice(line).map_err(|e| invalid(&format!("invalid snapshot ({e})")))?;
    if !matches!(frame.version, 1 | VERSION) {
        return Err(invalid("unsupported snapshot version"));
    }
    frame.host.spikes.sort_unstable_by_key(|s| s.core);
    let host = &frame.host;
    if host.spikes.windows(2).any(|p| p[0].core == p[1].core) {
        return Err(invalid("duplicate CPU spike"));
    }
    if !host.core_ids.is_empty()
        && (host.core_ids.len() != host.cores.len()
            || host.core_ids.windows(2).any(|v| v[0] >= v[1]))
    {
        return Err(invalid("invalid logical CPU identities"));
    }
    if host
        .cores
        .iter()
        .flatten()
        .any(|v| !(0.0..=100.0).contains(v))
        || host.spikes.iter().any(|s| {
            host.load(s.core) != Some(s.cpu_percent)
                || !(0.0..s.cpu_percent).contains(&s.previous_percent)
        })
    {
        return Err(invalid("invalid logical CPU reading"));
    }
    for p in frame
        .processes
        .iter_mut()
        .chain(frame.events.iter_mut().map(|e| &mut e.process))
    {
        p.name = clean(&p.name);
        if let Some(a) = &mut p.assessment {
            if a.findings.is_empty() || a.findings.len() > 64 {
                return Err(invalid("invalid number of findings"));
            }
            let mut total = 0_u8;
            for f in &mut a.findings {
                if !(1..=100).contains(&f.score)
                    || f.rule.len() > 40
                    || f.reason.chars().count() > 160
                {
                    return Err(invalid("invalid finding"));
                }
                f.rule = clean(&f.rule);
                f.reason = clean(&f.reason);
                total = (total + f.score).min(100);
            }
            if a.score != total {
                return Err(invalid("inconsistent risk score"));
            }
        }
    }
    for e in &frame.events {
        if (e.kind == crate::model::EventKind::Alert) == e.new_rules.is_empty()
            || e.new_rules.len() > e.process.findings().len()
            || e.new_rules
                .iter()
                .any(|id| !e.process.findings().iter().any(|f| f.rule == id))
        {
            return Err(invalid("inconsistent alert triggers"));
        }
    }
    if let Some(group) = &mut frame.thread_sample {
        for t in &mut group.entries {
            t.name = clean(&t.name);
        }
    }
    frame.processes.sort_unstable_by_key(|p| p.pid);
    if frame
        .processes
        .windows(2)
        .any(|pair| pair[0].pid == pair[1].pid)
    {
        return Err(invalid("duplicate PID"));
    }
    Ok(frame)
}

pub enum Recorder {
    Single(BufWriter<File>),
    Rolling(rolling::Writer),
}

fn new_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

impl Recorder {
    pub fn create(path: &Path) -> io::Result<Self> {
        Ok(Self::Single(BufWriter::with_capacity(
            64 * 1024,
            new_file(path)?,
        )))
    }

    pub fn rolling(path: &Path, budget: u64) -> io::Result<Self> {
        rolling::Writer::create(path, budget).map(Self::Rolling)
    }

    pub fn append(&mut self, frame: &Frame) -> io::Result<()> {
        match self {
            Self::Single(w) => {
                serde_json::to_writer(&mut *w, frame)?;
                w.write_all(b"\n")?;
                w.flush()
            }
            Self::Rolling(w) => w.append(frame),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture;

    #[test]
    fn recording_round_trip_sanitizes_sorts_and_never_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("out.jsonl");
        let mut frame = fixture(&[(10, 0), (2, 0)]);
        frame.processes[0].name = "\u{1b}[H".into();
        let mut writer = Recorder::create(&path).unwrap();
        writer.append(&frame).unwrap();
        writer.append(&frame).unwrap();
        drop(writer);
        assert!(Recorder::create(&path).is_err());
        let mut source = Source::open(Some(&path), Options::default()).unwrap();
        let first = source.next(&Request::default()).unwrap().unwrap();
        assert_eq!(first.processes[0].pid, 2);
        assert_eq!(first.by_pid(10).unwrap().name, "�[H");
        assert!(source.next(&Request::default()).unwrap().is_some());
        assert!(source.next(&Request::default()).unwrap().is_none());
    }

    #[test]
    fn version_one_and_untrusted_findings_replay_safely() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.jsonl");
        let read = || {
            Source::open(Some(&path), Options::default())
                .unwrap()
                .next(&Request::default())
        };
        let mut legacy = serde_json::to_value(fixture(&[(1, 0)])).unwrap();
        legacy["version"] = 1.into();
        let host = legacy["host"].as_object_mut().unwrap();
        for name in ["cached_exits", "core_ids", "spikes", "detection"] {
            host.remove(name);
        }
        std::fs::write(&path, legacy.to_string()).unwrap();
        let old = read().unwrap().unwrap();
        assert_eq!(old.host.load(3), Some(42.0));
        assert_eq!(old.processes[0].risk(), 0);
        let mut f = fixture(&[(1, 0)]);
        f.processes[0].assessment = Some(Box::new(crate::model::Assessment {
            score: 32,
            findings: vec![crate::model::Finding {
                score: 32,
                rule: "test".into(),
                reason: "unsafe\x1b[2J".into(),
            }],
        }));
        std::fs::write(&path, serde_json::to_vec(&f).unwrap()).unwrap();
        assert_eq!(
            read().unwrap().unwrap().processes[0].findings()[0].reason,
            "unsafe�[2J"
        );
        f.processes[0].assessment.as_mut().unwrap().score = 47;
        std::fs::write(&path, serde_json::to_vec(&f).unwrap()).unwrap();
        assert!(read().is_err());
    }

    #[test]
    fn rejects_bad_input_instead_of_showing_partial_snapshots() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("in.jsonl");
        let mut frame = fixture(&[]);
        frame.version = VERSION + 1;
        for text in [
            String::new(),
            "{".into(),
            serde_json::to_string(&frame).unwrap(),
            serde_json::to_string(&fixture(&[(1, 0), (1, 1)])).unwrap(),
        ] {
            std::fs::write(&path, text).unwrap();
            let mut source = Source::open(Some(&path), Options::default()).unwrap();
            assert!(source.next(&Request::default()).is_err());
        }
    }
}
