//! Most processes are idle between scans. Share equal readings between history
//! frames while retaining exact ages (including the host's sub-second rounding).
//! Only the current view needs a flat array of full processes.
use crate::model::{Event, Frame, Host, Io, Key, Process};
use std::{collections::VecDeque, rc::Rc};

/// Context loaded newest first on a seek. An earlier reading can share an
/// unchanged process with its newer neighbor just as it can during live use.
#[derive(Default)]
pub struct Context {
    pub frames: VecDeque<Saved>,
    pub rows: usize,
    pub limited: bool,
}

impl Context {
    pub fn prepend(&mut self, frame: &Frame, count: usize, budget: usize) -> bool {
        let rows = self.rows + row_count(frame, frame.processes.len());
        self.limited = rows > budget;
        if self.limited && !self.frames.is_empty() {
            return false;
        }
        self.rows = rows;
        self.frames
            .push_front(Saved::capture(frame, self.frames.front()));
        self.frames.len() < count && !self.limited
    }
}

fn row_count(frame: &Frame, processes: usize) -> usize {
    processes
        + frame.events.len()
        + frame.host.cores.len()
        + frame.host.spikes.len()
        + frame.thread_sample.as_ref().map_or(0, |s| s.entries.len())
}

struct Reading {
    data: Rc<Process>,
    age_secs: u64,
}

pub struct Saved {
    metadata: Frame,
    readings: Vec<Reading>,
    pub io: Option<Io>,
    pub partial: bool,
}

impl Saved {
    pub fn capture(frame: &Frame, previous: Option<&Self>) -> Self {
        let mut old = previous.map_or(&[][..], |saved| saved.readings.as_slice());
        let mut readings = Vec::with_capacity(frame.processes.len());
        let mut io = None::<Io>;
        let mut partial = false;
        for p in &frame.processes {
            if let Some(v) = p.io_bytes_per_sec {
                let total = io.get_or_insert_default();
                total.read = total.read.saturating_add(v.read);
                total.write = total.write.saturating_add(v.write);
            } else {
                partial |= p.io_bytes.is_none() && frame.host.io_enabled;
            }
            while old.first().is_some_and(|r| r.data.pid < p.pid) {
                old = &old[1..];
            }
            let mut sample = p.clone();
            sample.age_secs = 0;
            sample.observed_at = None;
            let data = match old.first() {
                Some(r) if *r.data == sample => Rc::clone(&r.data),
                _ => Rc::new(sample),
            };
            readings.push(Reading {
                data,
                age_secs: p.age_secs,
            });
        }
        let metadata = Frame {
            version: frame.version,
            platform: frame.platform,
            timestamp_ms: frame.timestamp_ms,
            interval_ms: frame.interval_ms,
            scan_us: frame.scan_us,
            host: frame.host.clone(),
            processes: Vec::new(),
            events: frame.events.clone(),
            thread_sample: frame.thread_sample.clone(),
        };
        Self {
            metadata,
            readings,
            io,
            partial,
        }
    }

    pub fn timestamp(&self) -> u64 {
        self.metadata.timestamp_ms
    }

    pub fn host(&self) -> &Host {
        &self.metadata.host
    }

    pub fn events(&self) -> &[Event] {
        &self.metadata.events
    }

    pub fn row_count(&self) -> usize {
        row_count(&self.metadata, self.readings.len())
    }

    pub fn metrics(&self, key: Key) -> Option<(Option<f32>, u64)> {
        let index = self
            .readings
            .binary_search_by_key(&key.pid, |r| r.data.pid)
            .ok()?;
        let p = &self.readings[index].data;
        (p.start_id == key.start_id).then_some((p.cpu_percent, p.rss_bytes))
    }

    pub fn restore(&self) -> Frame {
        let mut result = self.metadata.clone();
        result.processes = self
            .readings
            .iter()
            .map(|r| {
                let mut p = (*r.data).clone();
                p.age_secs = r.age_secs;
                p
            })
            .collect();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture;

    #[test]
    fn unchanged_rows_share_storage_and_restore_exact_ages() {
        let mut frame = fixture(&[(1, 0), (2, 0), (3, 0), (4, 0)]);
        let mut live = frame.clone();
        live.processes[0].observed_at = Some(std::time::Instant::now());
        let stored = Saved::capture(&live, None);
        let old = frame.processes[2].key();
        frame.processes.remove(0);
        frame.processes[0].age_secs = 1234;
        frame.processes[1].start_id += 1;
        frame.processes[2].cpu_percent = None;
        let next = Saved::capture(&frame, Some(&stored));
        assert!(Rc::ptr_eq(&stored.readings[1].data, &next.readings[0].data));
        assert!(!Rc::ptr_eq(
            &stored.readings[2].data,
            &next.readings[1].data
        ));
        assert!(!Rc::ptr_eq(
            &stored.readings[3].data,
            &next.readings[2].data
        ));
        assert!(next.metrics(old).is_none());
        assert_eq!(stored.restore().processes[1].age_secs, 0);
        assert_eq!(next.restore().processes, frame.processes);
    }
}
