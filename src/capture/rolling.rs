//! Bounded, headless recording. Each segment is an ordinary JSONL recording.
//! A fresh private directory keeps existing captures out of the eviction queue.
use std::{
    collections::VecDeque,
    fs::{self, DirBuilder, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use super::{MAX_LINE, new_file};
use crate::model::Frame;

// Rotate AFTER reaching this fraction of the budget. With variable frame
// sizes this bounds the number of segment handles needed for a reader.
const PARTS: u64 = 16;
const PREFIX: &str = "rustymon-";

struct Segment {
    path: PathBuf,
    size: u64,
}

pub struct Writer {
    directory: PathBuf,
    budget: u64,
    total: u64,
    next_id: u64,
    segments: VecDeque<Segment>,
    current: Option<File>,
    line: Vec<u8>,
}

impl Writer {
    pub fn create(directory: &Path, budget: u64) -> io::Result<Self> {
        let mut dir = DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            dir.mode(0o700);
        }
        // Recursive creation would accept an existing path.
        dir.recursive(false).create(directory).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                io::Error::new(
                    e.kind(),
                    "--record-dir requires a new directory for each session",
                )
            } else {
                e
            }
        })?;
        Ok(Self {
            directory: directory.into(),
            budget,
            total: 0,
            next_id: 0,
            segments: VecDeque::new(),
            current: None,
            line: Vec::with_capacity(64 * 1024),
        })
    }

    fn rotate(&mut self) -> io::Result<()> {
        let path = self
            .directory
            .join(format!("{PREFIX}{:020}.jsonl", self.next_id));
        self.current = Some(new_file(&path)?);
        self.next_id += 1;
        self.segments.push_back(Segment { path, size: 0 });
        Ok(())
    }

    pub fn append(&mut self, frame: &Frame) -> io::Result<()> {
        self.line.clear();
        serde_json::to_writer(&mut self.line, frame)?;
        self.line.push(b'\n');
        let n = self.line.len() as u64;
        // Check before rotation. A single oversized sample must not discard
        // already usable history or leave a split frame between segments.
        if n > MAX_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "recording frame exceeds 64 MiB",
            ));
        }
        if n > self.budget {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("one sample needs {n} bytes, increase --record-mib"),
            ));
        }
        let available = self.budget - n;
        if self
            .segments
            .back()
            .is_none_or(|last| last.size >= self.budget.div_ceil(PARTS) || last.size > available)
        {
            self.rotate()?;
        }
        while self.total > available {
            let oldest = self.segments.front().unwrap();
            // Only paths created by this writer enter the queue. The active
            // segment now has room, so it will never be selected here.
            retire(&oldest.path)?;
            self.total -= oldest.size;
            self.segments.pop_front();
        }
        self.current.as_mut().unwrap().write_all(&self.line)?;
        self.segments.back_mut().unwrap().size += n;
        self.total += n;
        Ok(())
    }
}

#[cfg(not(windows))]
fn retire(path: &Path) -> io::Result<()> {
    fs::remove_file(path)
}

#[cfg(windows)]
fn retire(path: &Path) -> io::Result<()> {
    // An open replay can keep a deleted file discoverable until its last
    // handle closes. Move it out of the set of readable segments first.
    let retired = path.with_extension("retired");
    if retired.try_exists()? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "retired segment path is in use",
        ));
    }
    fs::rename(path, &retired)?;
    fs::remove_file(retired)
}

fn segment_id(path: &Path) -> Option<u64> {
    let digits = path
        .file_name()?
        .to_str()?
        .strip_prefix(PREFIX)?
        .strip_suffix(".jsonl")?;
    if digits.len() != 20 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Pin a bounded set of files so an active collector can rotate past an
/// investigation. Capture lengths as well: replay ends at the time of opening.
pub(super) fn snapshot(dir: &Path) -> io::Result<Vec<(File, u64)>> {
    // Opening can race removal of the oldest segment. Retry a fresh listing,
    // never stitch together two different generations of the directory.
    let mut attempts = 3;
    loop {
        match open_parts(dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound && attempts > 1 => attempts -= 1,
            result => return result,
        }
    }
}

fn open_parts(dir: &Path) -> io::Result<Vec<(File, u64)>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let Some(id) = segment_id(&path) else {
            continue;
        };
        if !entry.file_type()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid recording segment",
            ));
        }
        // A writer opens a replacement just before evicting the oldest part.
        if paths.len() > PARTS as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many recording segments",
            ));
        }
        paths.push((id, path));
    }
    paths.sort_unstable_by_key(|(id, _)| *id);
    if paths.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "no RustyMon segments in recording directory",
        ));
    }
    if paths
        .windows(2)
        .any(|w| w[0].0.checked_add(1) != Some(w[1].0))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing recording segment",
        ));
    }
    paths
        .into_iter()
        .map(|(_, path)| {
            let file = File::open(path)?;
            let end = file.metadata()?.len();
            Ok((file, end))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        capture::{Replay, SeekTarget, Source},
        model::{CoreSpike, fixture},
        scanner::{Options, Request},
    };

    fn frame(index: u64) -> Frame {
        let mut f = fixture(&[(1, 0)]);
        f.timestamp_ms += 500 * index;
        f
    }

    fn size(frame: &Frame) -> u64 {
        serde_json::to_vec(frame).unwrap().len() as u64 + 1
    }

    fn read_all(mut replay: Replay) -> Vec<u64> {
        let mut times = Vec::new();
        while let Some(f) = replay.next().unwrap() {
            times.push(f.timestamp_ms);
        }
        times
    }

    #[test]
    fn rotation_is_bounded_and_an_open_replay_keeps_its_own_view() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("capture");
        let budget = 5 * size(&frame(0));
        let mut writer = Writer::create(&path, budget).unwrap();
        fs::write(path.join("unrelated.jsonl"), "untouched").unwrap();
        for i in 0..5 {
            writer.append(&frame(i)).unwrap();
        }
        let pinned = Replay::open(&path).unwrap();
        for i in 5..12 {
            writer.append(&frame(i)).unwrap();
            assert_eq!(writer.total, budget);
            let on_disk: u64 = snapshot(&path).unwrap().iter().map(|(_, n)| *n).sum();
            assert_eq!(on_disk, budget);
        }
        assert_eq!(
            read_all(pinned),
            (0..5).map(|i| frame(i).timestamp_ms).collect::<Vec<_>>()
        );
        assert_eq!(
            read_all(Replay::open(&path).unwrap()),
            (7..12).map(|i| frame(i).timestamp_ms).collect::<Vec<_>>()
        );
        assert!(Writer::create(&path, budget).is_err());
        assert_eq!(
            fs::read_to_string(path.join("unrelated.jsonl")).unwrap(),
            "untouched"
        );
    }

    #[test]
    fn reader_sees_only_committed_frames_present_at_open() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("log");
        let mut w = Writer::create(&path, 1024 * 1024).unwrap();
        w.append(&frame(0)).unwrap();
        let frozen = Replay::open(&path).unwrap();
        w.append(&frame(1)).unwrap();
        w.current
            .as_mut()
            .unwrap()
            .write_all(b"{\"version\":2,\"partial\":\"\xff")
            .unwrap();
        let current = Replay::open(&path).unwrap();
        assert_eq!(read_all(frozen), [frame(0).timestamp_ms]);
        assert_eq!(
            read_all(current),
            [frame(0).timestamp_ms, frame(1).timestamp_ms]
        );
        w.current.as_mut().unwrap().write_all(b"\n").unwrap();
        let mut corrupt = Replay::open(&path).unwrap();
        assert!(corrupt.next().unwrap().is_some());
        assert!(corrupt.next().unwrap().is_some());
        assert!(
            corrupt.next().is_err(),
            "a completed malformed frame is an error"
        );
    }

    #[test]
    fn oversized_sample_preserves_all_previous_frames() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("log");
        let mut writer = Writer::create(&path, size(&frame(0))).unwrap();
        writer.append(&frame(0)).unwrap();
        let mut large = frame(1);
        large.processes[0].name = "too-long-for-one-frame".into();
        assert!(writer.append(&large).is_err());
        assert_eq!(
            read_all(Replay::open(&path).unwrap()),
            [frame(0).timestamp_ms]
        );
        writer.append(&frame(2)).unwrap();
        assert_eq!(
            read_all(Replay::open(&path).unwrap()),
            [frame(2).timestamp_ms]
        );
    }

    #[test]
    fn variable_sized_frames_form_a_contiguous_suffix() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("capture");
        let budget = size(&frame(0)) * 73;
        let mut writer = Writer::create(&path, budget).unwrap();
        for i in 0..350 {
            let mut f = frame(i);
            f.processes[0].name = "x".repeat((i * 111 % 2300) as usize).into();
            writer.append(&f).unwrap();
            assert!(writer.total <= budget);
            assert!(writer.segments.len() <= PARTS as usize);
        }
        let times = read_all(Replay::open(&path).unwrap());
        assert!(times.len() > 1 && times.len() < 350);
        assert!(times.windows(2).all(|w| w[1] == w[0] + 500));
        assert_eq!(times.last().copied(), Some(frame(349).timestamp_ms));
    }

    #[test]
    fn seek_can_cross_segments_and_resume_after_the_selected_spike() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("log");
        let mut writer = Writer::create(&path, 12 * size(&frame(0))).unwrap();
        for i in 0..14 {
            let mut f = frame(i);
            if i == 6 || i == 10 {
                f.host.cores[3] = Some(99.0);
                f.host.spikes.push(CoreSpike {
                    core: 3,
                    previous_percent: 25.0,
                    cpu_percent: 99.0,
                });
            }
            writer.append(&f).unwrap();
        }
        let mut source = Source::open(Some(&path), Options::default()).unwrap();
        let mut visited = Vec::new();
        source
            .seek(SeekTarget::LastSpike, 0, |frame| {
                visited.push(frame.timestamp_ms);
                visited.len() < 4
            })
            .unwrap();
        assert_eq!(visited, [10, 9, 8, 7].map(|i| frame(i).timestamp_ms));
        for i in 10..14 {
            let actual = source.next(&Request::default()).unwrap().unwrap();
            assert_eq!(actual.timestamp_ms, frame(i).timestamp_ms);
        }
        assert!(source.next(&Request::default()).unwrap().is_none());
        fs::remove_file(&writer.segments[1].path).unwrap();
        assert!(
            Replay::open(&path).is_err(),
            "a gap must not silently join two segments"
        );
    }
}
