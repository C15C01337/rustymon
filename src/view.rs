//! Index-only views. Sorting, folding and filtering never change a stored snapshot.
use std::{cmp::Ordering, collections::HashSet};

use crate::{
    filter::Filter,
    model::{Frame, Key, Process},
};
use clap::ValueEnum;

#[derive(ValueEnum, Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Sort {
    #[default]
    Cpu,
    #[value(alias = "rss", alias = "memory")]
    Mem,
    Growth,
    Read,
    Write,
    Io,
    Pid,
    Ppid,
    Name,
    Age,
    Threads,
    State,
}

impl Sort {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU%",
            Self::Mem => "RSS",
            Self::Growth => "ΔRSS",
            Self::Read => "READ/s",
            Self::Write => "WRITE/s",
            Self::Io => "I/O/s",
            Self::Pid => "PID",
            Self::Ppid => "PPID",
            Self::Name => "PROCESS",
            Self::Age => "AGE",
            Self::Threads => "THR",
            Self::State => "S",
        }
    }

    pub fn descending(self, reverse: bool) -> bool {
        !matches!(self, Self::Pid | Self::Ppid | Self::Name | Self::State) ^ reverse
    }

    fn compare(
        self,
        a: &Process,
        b: &Process,
        ad: Option<i64>,
        bd: Option<i64>,
        reverse: bool,
    ) -> Ordering {
        let desc = self.descending(reverse);
        let order = match self {
            Self::Cpu => {
                return optional(a.cpu_percent, b.cpu_percent, desc)
                    .then_with(|| b.rss_bytes.cmp(&a.rss_bytes));
            }
            Self::Growth => return optional(ad, bd, desc),
            Self::Read | Self::Write | Self::Io => {
                let value = |p: &Process| {
                    p.io_bytes_per_sec.map(|v| match self {
                        Self::Read => v.read,
                        Self::Write => v.write,
                        _ => v.total(),
                    })
                };
                return optional(value(a), value(b), desc);
            }
            Self::Mem => a.rss_bytes.cmp(&b.rss_bytes),
            Self::Pid => a.pid.cmp(&b.pid),
            Self::Ppid => a.ppid.cmp(&b.ppid),
            Self::Name => a
                .name
                .bytes()
                .map(|v| v.to_ascii_lowercase())
                .cmp(b.name.bytes().map(|v| v.to_ascii_lowercase())),
            Self::Age => a.age_secs.cmp(&b.age_secs),
            Self::Threads => a.threads.cmp(&b.threads),
            Self::State => a.state.label().cmp(b.state.label()),
        };
        if desc { order.reverse() } else { order }
    }
}

fn optional<T: PartialOrd>(a: Option<T>, b: Option<T>, desc: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => {
            let order = a.partial_cmp(&b).unwrap_or(Ordering::Equal);
            if desc { order.reverse() } else { order }
        }
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (None, None) => Ordering::Equal,
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Row {
    pub index: usize,
    pub growth: Option<i64>,
    pub depth: usize,
    pub has_children: bool,
    pub folded: bool,
}

#[derive(Default)]
pub struct View {
    pub filter: Filter,
    pub root: Option<Key>,
    pub sort: Sort,
    pub reverse: bool,
    pub tree: bool,
    pub folded: HashSet<Key>,
}

impl View {
    pub fn rows(&self, frame: &Frame, baseline: Option<&Frame>) -> Vec<Row> {
        let scope = self.root.map(|key| subtree(frame, key));
        let mut rows = Vec::with_capacity(frame.processes.len());
        for (index, p) in frame.processes.iter().enumerate() {
            if scope.as_ref().is_some_and(|mask| !mask[index]) {
                continue;
            }
            let growth = if let Some(base) = baseline {
                base.lookup(p.key()).map(|old| p.growth(old))
            } else {
                p.rss_delta
            };
            if self.filter.matches(p, None, growth) {
                rows.push(Row {
                    index,
                    growth,
                    ..Row::default()
                });
            }
        }
        rows.sort_unstable_by(|a, b| {
            let pa = &frame.processes[a.index];
            let pb = &frame.processes[b.index];
            self.sort
                .compare(pa, pb, a.growth, b.growth, self.reverse)
                .then_with(|| pa.pid.cmp(&pb.pid))
        });
        if self.tree {
            self.tree_rows(frame, &rows)
        } else {
            rows
        }
    }

    fn tree_rows(&self, frame: &Frame, rows: &[Row]) -> Vec<Row> {
        // Build lists in sort order. A missing, newer or filtered parent makes a root.
        let mut positions = vec![None; frame.processes.len()];
        for (i, row) in rows.iter().enumerate() {
            positions[row.index] = Some(i);
        }
        let mut children = vec![Vec::new(); rows.len()];
        let mut roots = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let p = &frame.processes[row.index];
            let parent = frame.parent_index(p).and_then(|j| positions[j]);
            if let Some(j) = parent {
                children[j].push(i);
            } else {
                roots.push(i);
            }
        }
        let mut result = Vec::with_capacity(rows.len());
        let mut seen = vec![false; rows.len()];
        let mut stack = Vec::new();
        // No recursion, even for deep process chains. The second pass handles cycles
        // (e.g. parents with equal start ticks) and never resurrects folded rows.
        for root in roots.into_iter().chain(0..rows.len()) {
            if seen[root] {
                continue;
            }
            stack.push((root, 0, true));
            while let Some((i, depth, visible)) = stack.pop() {
                if std::mem::replace(&mut seen[i], true) {
                    continue;
                }
                let mut row = rows[i];
                row.depth = depth;
                row.has_children = !children[i].is_empty();
                row.folded =
                    row.has_children && self.folded.contains(&frame.processes[row.index].key());
                if visible {
                    result.push(row);
                }
                stack.extend(
                    children[i]
                        .iter()
                        .rev()
                        .map(|&j| (j, depth + 1, visible && !row.folded)),
                );
            }
        }
        result
    }
}

// Find descendants before filtering so a hidden intermediate parent cannot
// detach a matching grandchild. Resolve each path once, including parent cycles.
fn subtree(frame: &Frame, root: Key) -> Vec<bool> {
    let mut included = vec![false; frame.processes.len()];
    if frame.lookup(root).is_none() {
        return included;
    }
    let mut seen = vec![false; frame.processes.len()];
    let mut path = Vec::new();
    for mut i in 0..frame.processes.len() {
        if seen[i] {
            continue;
        }
        let found = loop {
            if std::mem::replace(&mut seen[i], true) {
                break included[i];
            }
            path.push(i);
            let p = &frame.processes[i];
            if p.key() == root {
                break true;
            }
            let Some(parent) = frame.parent_index(p) else {
                break false;
            };
            i = parent;
        };
        for index in path.drain(..) {
            included[index] = found;
        }
    }
    included
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture;

    #[test]
    fn subtree_survives_filters_and_never_follows_reused_parent_ids() {
        let mut frame = fixture(&[(1, 0), (2, 3), (3, 2), (4, 2), (5, 4), (6, 1)]);
        let root = frame.processes[1].key();
        let view = View {
            root: Some(root),
            filter: Filter::parse("!pid:4").unwrap(),
            ..View::default()
        };
        let ids = |f: &Frame| {
            view.rows(f, None)
                .into_iter()
                .map(|row| f.processes[row.index].pid)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&frame), [5, 3, 2]);
        frame.processes[3].start_id += 1;
        assert_eq!(ids(&frame), [3, 2]);
        frame.processes[1].start_id += 1;
        assert!(ids(&frame).is_empty());
    }

    #[test]
    fn tree_folds_and_filters_without_losing_order() {
        let frame = fixture(&[(1, 0), (2, 1), (3, 1), (4, 2), (5, 99)]);
        let mut view = View {
            tree: true,
            ..Default::default()
        };
        let list = |v: &View| {
            v.rows(&frame, None)
                .iter()
                .map(|r| (frame.processes[r.index].pid, r.depth))
                .collect::<Vec<_>>()
        };
        assert_eq!(list(&view), [(5, 0), (1, 0), (3, 1), (2, 1), (4, 2)]);
        view.folded.insert(frame.processes[1].key());
        assert_eq!(list(&view), [(5, 0), (1, 0), (3, 1), (2, 1)]);
        view.filter = Filter::parse("pid>2").unwrap();
        assert_eq!(list(&view), [(5, 0), (4, 0), (3, 0)]);
    }

    #[test]
    fn cycles_reused_parents_and_deep_chains_terminate() {
        let view = View {
            tree: true,
            ..Default::default()
        };
        let mut frame = fixture(&[(1, 2), (2, 1), (3, 3), (4, 3)]);
        frame.processes[2].start_id = 2;
        assert_eq!(
            view.rows(&frame, None)
                .iter()
                .map(|row| row.depth)
                .collect::<Vec<_>>(),
            [0, 0, 0, 1]
        );
        let deep = fixture(&(1..=10_000).map(|i| (i, i - 1)).collect::<Vec<_>>());
        assert_eq!(view.rows(&deep, None).last().unwrap().depth, 9999);
    }

    #[test]
    fn unavailable_values_stay_last_and_baseline_checks_start_id() {
        let base = fixture(&[(1, 0), (2, 0), (3, 0)]);
        let mut frame = base.clone();
        frame.processes[0].rss_bytes += 50;
        frame.processes[1].rss_bytes -= 10;
        frame.processes[2].start_id += 1;
        let mut view = View {
            sort: Sort::Growth,
            ..Default::default()
        };
        assert_eq!(view.rows(&frame, Some(&base))[0].growth, Some(50));
        view.reverse = true;
        assert_eq!(view.rows(&frame, Some(&base))[0].growth, Some(-10));
        assert_eq!(view.rows(&frame, Some(&base))[2].growth, None);
    }
}
