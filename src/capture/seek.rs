//! Reverse-search a recording without indexing the process table or replaying
//! hours of samples. Normal forward replay still validates each displayed frame.
use std::{
    collections::VecDeque,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
};

use serde::{Deserialize, de::IgnoredAny};

use super::MAX_LINE;
use crate::model::{EventKind, Frame};

const BLOCK: u64 = 256 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, clap::ValueEnum)]
pub enum SeekTarget {
    Latest,
    LastSpike,
    LastAlert,
    LastWatch,
}

#[derive(Clone, Copy, Debug)]
pub struct SeekPosition {
    pub newest_ms: u64,
    pub target: SeekTarget,
}

impl SeekTarget {
    pub fn label(self) -> &'static str {
        match self {
            Self::Latest => "latest sample",
            Self::LastSpike => "last CPU spike",
            Self::LastAlert => "last alert",
            Self::LastWatch => "last watch match",
        }
    }
}

struct Search {
    target: SeekTarget,
    ago_ms: u64,
    newest_ms: Option<u64>,
    oldest_ms: Option<u64>,
}

impl Search {
    fn matches(&mut self, line: &[u8]) -> io::Result<bool> {
        // Ignore the heavy process and thread arrays during the search.
        #[derive(Deserialize)]
        struct Markers {
            timestamp_ms: u64,
            host: Host,
            events: Vec<Marker>,
        }
        #[derive(Deserialize)]
        struct Host {
            #[serde(default)]
            spikes: Vec<IgnoredAny>,
        }
        #[derive(Deserialize)]
        struct Marker {
            kind: EventKind,
        }
        let marks: Markers = serde_json::from_slice(line).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("invalid recording during search ({e})"),
            )
        })?;
        let newest = *self.newest_ms.get_or_insert(marks.timestamp_ms);
        self.oldest_ms = Some(marks.timestamp_ms);
        if newest.saturating_sub(marks.timestamp_ms) < self.ago_ms {
            return Ok(false);
        }
        Ok(match self.target {
            SeekTarget::Latest => true,
            SeekTarget::LastSpike => !marks.host.spikes.is_empty(),
            SeekTarget::LastAlert => marks.events.iter().any(|e| e.kind == EventKind::Alert),
            SeekTarget::LastWatch => marks.events.iter().any(|e| e.kind == EventKind::Watch),
        })
    }
}

struct ReverseLines {
    end: u64,
    base: u64,
    block: Vec<u8>,
}

impl ReverseLines {
    fn new(end: u64) -> Self {
        Self {
            end,
            base: end,
            block: Vec::new(),
        }
    }

    /// The last byte is either a line terminator or part of an unterminated
    /// final line. In both cases, search strictly before it for the prior LF.
    fn previous(&mut self, file: &mut File) -> io::Result<Option<Range<u64>>> {
        let end = self.end;
        if end == 0 {
            return Ok(None);
        }
        let mut before = end - 1;
        let start = loop {
            if before == 0 {
                break 0;
            }
            if before <= self.base {
                let top = if before == end - 1 { end } else { before };
                self.base = top.saturating_sub(BLOCK);
                self.block.resize((top - self.base) as usize, 0);
                file.seek(SeekFrom::Start(self.base))?;
                file.read_exact(&mut self.block)?;
            }
            let bytes = &self.block[..(before - self.base) as usize];
            if let Some(i) = bytes.iter().rposition(|&b| b == b'\n') {
                break self.base + i as u64 + 1;
            }
            before = self.base;
            if end - before > MAX_LINE {
                break before;
            }
        };
        if end - start > MAX_LINE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "recording frame exceeds 64 MiB",
            ));
        }
        self.end = start;
        Ok(Some(start..end))
    }

    fn read<'a>(
        &'a self,
        file: &mut File,
        range: Range<u64>,
        scratch: &'a mut Vec<u8>,
    ) -> io::Result<&'a [u8]> {
        // A frame crossing a block boundary needs a separate contiguous read.
        if range.start >= self.base && range.end <= self.base + self.block.len() as u64 {
            let start = (range.start - self.base) as usize;
            let end = (range.end - self.base) as usize;
            return Ok(&self.block[start..end]);
        }
        scratch.resize((range.end - range.start) as usize, 0);
        file.seek(SeekFrom::Start(range.start))?;
        file.read_exact(scratch)?;
        Ok(scratch)
    }
}

/// For an active rolling session the newline commits a frame. Plain JSONL
/// files still support a final valid JSON object without a newline.
pub(super) fn complete_length(file: &mut File, end: u64) -> io::Result<u64> {
    if end == 0 {
        return Ok(0);
    }
    let mut byte = [0];
    file.seek(SeekFrom::Start(end - 1))?;
    file.read_exact(&mut byte)?;
    let length = if byte[0] == b'\n' {
        end
    } else {
        ReverseLines::new(end).previous(file)?.unwrap().start
    };
    file.rewind()?;
    Ok(length)
}

pub(super) fn locate(
    files: &mut VecDeque<(File, u64)>,
    target: SeekTarget,
    ago_ms: u64,
    mut visit: impl FnMut(&Frame) -> bool,
) -> io::Result<(SeekPosition, Frame)> {
    let mut search = Search {
        target,
        ago_ms,
        newest_ms: None,
        oldest_ms: None,
    };
    let mut selected = None;
    let mut scratch = Vec::new();
    'files: for (i, (file, length)) in files.iter_mut().enumerate().rev() {
        if *length == u64::MAX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seeking requires a regular recording file",
            ));
        }
        let mut lines = ReverseLines::new(*length);
        while let Some(range) = lines.previous(file)? {
            let line = lines.read(file, range.clone(), &mut scratch)?;
            if selected.is_none() && !search.matches(line)? {
                continue;
            }
            let frame = super::decode(line, &format_args!("at byte {}", range.start))?;
            let more = visit(&frame);
            if selected.is_none() {
                // Save the matching frame for the next forward read. It may
                // live in a different segment from its context.
                selected = Some((i, range.end, frame));
            }
            if !more {
                break 'files;
            }
        }
    }
    let (index, offset, frame) = selected.ok_or_else(|| {
        let Some((end, start)) = search.newest_ms.zip(search.oldest_ms) else {
            return io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "no complete samples in recording",
            );
        };
        let mut message = if ago_ms == 0 {
            format!("{} not found in recording", target.label())
        } else {
            format!(
                "no matching sample at least {} before the end of the recording",
                crate::format::span(ago_ms)
            )
        };
        if let Some(span) = end.checked_sub(start) {
            message.push_str(&format!(" (recorded span {})", crate::format::span(span)));
        }
        io::Error::new(io::ErrorKind::NotFound, message)
    })?;
    files.drain(..index);
    for (i, (file, length)) in files.iter_mut().enumerate() {
        let start = if i == 0 { offset } else { 0 };
        file.seek(SeekFrom::Start(start))?;
        *length -= start;
    }
    Ok((
        SeekPosition {
            newest_ms: search.newest_ms.unwrap(),
            target,
        },
        frame,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn fixture(data: &[u8]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(data).unwrap();
        file
    }

    #[test]
    fn backwards_matches_forward_boundaries_with_and_without_final_newline() {
        // Cover short lines, empty lines and every edge of a read block.
        let block = BLOCK as usize;
        for padding in [
            0,
            1,
            2,
            block - 2,
            block - 1,
            block,
            block + 1,
            2 * block + 17,
        ] {
            for last in ["", "\n", "z", "z\n", "\n\n", "abc\r\n"] {
                let mut data = b"a\nbb\n\n".to_vec();
                data.resize(data.len() + padding, b'x');
                data.extend_from_slice(b"\n");
                data.extend_from_slice(last.as_bytes());
                let mut file = fixture(&data);
                let mut reader = ReverseLines::new(data.len() as u64);
                for expected in data.split_inclusive(|c| *c == b'\n').rev() {
                    let r = reader.previous(&mut file).unwrap().unwrap();
                    assert_eq!(&data[r.start as usize..r.end as usize], expected);
                }
                assert!(reader.previous(&mut file).unwrap().is_none());
            }
        }
    }

    #[test]
    fn reverse_scan_bounds_record_size_even_without_a_newline() {
        let mut file = tempfile::tempfile().unwrap();
        file.set_len(MAX_LINE + 1).unwrap();
        let mut lines = ReverseLines::new(MAX_LINE + 1);
        assert_eq!(
            lines.previous(&mut file).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[test]
    fn active_tail_discards_an_incomplete_line_only() {
        for (data, length) in [
            ("", 0),
            ("a", 0),
            ("line\n", 5),
            ("good\nhalf", 5),
            ("a\nb\n", 4),
        ] {
            let mut file = fixture(data.as_bytes());
            assert_eq!(
                complete_length(&mut file, data.len() as u64).unwrap(),
                length
            );
            assert_eq!(file.stream_position().unwrap(), 0);
        }
        let mut data = b"one\ntwo\n".to_vec();
        data.resize(BLOCK as usize * 2, 0xff);
        let mut file = fixture(&data);
        assert_eq!(complete_length(&mut file, data.len() as u64).unwrap(), 8);
    }

    #[test]
    fn last_spike_lookup_handles_a_frame_larger_than_the_scan_block() {
        let line = |padding, hit| {
            let mut frame = crate::model::fixture(&[(101, 0)]);
            if hit {
                frame.host.cores[0] = Some(99.0);
                frame.host.spikes.push(crate::model::CoreSpike {
                    core: 0,
                    previous_percent: 10.0,
                    cpu_percent: 99.0,
                });
            }
            let mut obj = serde_json::to_value(frame).unwrap();
            obj["padding"] = "x".repeat(padding).into();
            obj.to_string()
        };
        let data = [
            line(1, false),
            line(2 * BLOCK as usize, true),
            line(5, false),
        ]
        .join("\n");
        let mut parts = VecDeque::from([(fixture(data.as_bytes()), data.len() as u64)]);
        let (_, frame) = locate(&mut parts, SeekTarget::LastSpike, 0, |_| false).unwrap();
        assert_eq!(frame.host.spikes.len(), 1);
        assert_eq!(
            parts[0].0.stream_position().unwrap() as usize,
            data.rfind('\n').unwrap() + 1
        );
    }
}
