use super::history::{Context, Saved};
use std::{collections::VecDeque, sync::Arc};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::{
    capture::{SeekPosition, SeekTarget},
    cli::Args,
    filter::{Filter, Watch},
    model::{Event, EventKind, Frame, Key, Process, clean},
    platform::Details,
    view::{Row, Sort, View},
};

// The activity log survives snapshot eviction and has its own bound.
const MAX_EVENTS: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Processes,
    Tree,
    Activity,
    Review,
    Cores,
}

impl Tab {
    pub const ALL: [Self; 5] = [
        Self::Processes,
        Self::Tree,
        Self::Activity,
        Self::Review,
        Self::Cores,
    ];

    pub fn next(self, backwards: bool) -> Self {
        let step = if backwards { Self::ALL.len() - 1 } else { 1 };
        Self::ALL[(self as usize + step) % Self::ALL.len()]
    }

    pub fn process_list(self) -> bool {
        matches!(self, Self::Processes | Self::Tree | Self::Review)
    }
}

pub struct LogEntry {
    pub sequence: u64,
    pub timestamp: u64,
    pub event: Event,
}

struct ActivityPosition {
    serial: u64,
    selected: usize,
    query: String,
    filter: Filter,
}

pub struct Editor {
    pub text: String,
    pub error: Option<String>,
}

pub struct App {
    pub view: View,
    pub tab: Tab,
    pub history: VecDeque<Saved>,
    snapshot: Arc<Frame>,
    pub position: usize,
    history_limit: usize,
    row_limit: usize,
    pub row_limited: bool,
    history_rows: usize,
    serial: u64,
    pub log: VecDeque<LogEntry>,
    context: Option<ActivityPosition>,
    pub rows: Vec<Row>,
    pub events: Vec<usize>,
    pub selected: usize,
    pub offset: usize,
    pub visible: usize,
    pub query: String,
    pub watch: Option<Watch>,
    pub editor: Option<Editor>,
    pub interval_ms: u64,
    pub paused: bool,
    pub step: bool,
    pub replay: bool,
    pub recording: bool,
    pub eof: bool,
    pub help: bool,
    pub help_scroll: usize,
    pub show_cores: bool,
    pub compact: bool,
    core_focus: Option<u32>,
    before_review: Option<(Sort, bool)>,
    pub inspect: bool,
    pub thread_view: bool,
    pub detail_scroll: usize,
    pub follow: Option<Key>,
    pub baseline: Option<Arc<Frame>>,
    pub details: Option<(Key, Result<Details, String>)>,
    pub notice: Option<String>,
    pub quit: bool,
}

impl App {
    pub fn new(args: &Args, view: View, first: Arc<Frame>, context: Context) -> Self {
        let mut app = Self {
            view,
            tab: if args.cores {
                Tab::Cores
            } else if args.events {
                Tab::Activity
            } else if args.tree {
                Tab::Tree
            } else if args.suspicious {
                Tab::Review
            } else {
                Tab::Processes
            },
            history: VecDeque::new(),
            snapshot: first.clone(),
            position: 0,
            history_limit: args.history as usize,
            row_limit: args.history_rows as usize,
            row_limited: false,
            history_rows: 0,
            serial: 0,
            log: VecDeque::new(),
            context: None,
            rows: Vec::new(),
            events: Vec::new(),
            selected: 0,
            offset: 0,
            visible: 1,
            query: clean(&args.filter).into(),
            watch: args.watch.clone(),
            editor: None,
            interval_ms: args.interval,
            paused: false,
            step: false,
            replay: args.replay.is_some(),
            recording: args.record.is_some(),
            eof: false,
            help: false,
            help_scroll: 0,
            show_cores: true,
            compact: args.compact,
            core_focus: None,
            before_review: args.suspicious.then_some((Sort::Cpu, false)),
            inspect: false,
            thread_view: false,
            detail_scroll: 0,
            follow: None,
            baseline: None,
            details: None,
            notice: None,
            quit: false,
        };
        if context.frames.is_empty() {
            app.push(first);
        } else {
            for saved in &context.frames {
                app.log_events(saved.timestamp(), saved.events());
            }
            app.history = context.frames;
            app.position = app.history.len() - 1;
            app.history_rows = context.rows;
            app.row_limited = context.limited;
            app.rebuild();
        }
        app
    }

    // Resolve the initial selection once the requested snapshot and its
    // history are available.
    pub fn start(&mut self, args: &Args, seek: Option<SeekPosition>) {
        if let Some(SeekPosition { target, newest_ms }) = seek {
            self.paused = true;
            let choose_view = self.tab == Tab::Processes
                && args.sort.is_none()
                && !args.reverse
                && args.threads.is_none()
                && args.filter.is_empty();
            self.core_focus = None;
            if target == SeekTarget::LastSpike {
                self.core_focus = self
                    .current()
                    .host
                    .spikes
                    .iter()
                    .max_by(|a, b| a.rise().total_cmp(&b.rise()))
                    .map(|s| s.core);
                if choose_view {
                    self.tab = Tab::Cores;
                }
            }
            let event = match target {
                SeekTarget::LastAlert => Some(EventKind::Alert),
                SeekTarget::LastWatch => Some(EventKind::Watch),
                _ => None,
            };
            if event.is_some() && choose_view {
                self.tab = Tab::Activity;
            }
            self.rebuild();
            if let Some(kind) = event
                && self.tab == Tab::Activity
                && let Some(i) = self.events.iter().position(|&j| {
                    self.log[j].sequence == self.serial && self.log[j].event.kind == kind
                })
            {
                self.select(i);
            }
            let age = newest_ms.checked_sub(self.current().timestamp_ms);
            let label = if target == SeekTarget::Latest && args.ago.is_some() {
                "sample"
            } else {
                target.label()
            };
            let offset = age
                .filter(|&ms| ms > 0)
                .map(|ms| format!("  ·  {} before end", crate::format::span(ms)))
                .unwrap_or_default();
            let inspect = match self.tab {
                Tab::Cores => "  ·  v processes",
                Tab::Activity if self.selected_event().is_some() => "  ·  v snapshot",
                _ => "",
            };
            self.notice = Some(format!(
                "Replay paused at {label}{offset}{inspect}  ·  ← → step  ·  Space plays"
            ));
        }
        if let Some(pid) = args.threads {
            if let Some(index) = self
                .rows
                .iter()
                .position(|r| self.current().processes[r.index].pid == pid)
            {
                self.select(index);
                self.toggle_threads();
            } else {
                self.notice = Some(format!("PID {pid} is not visible"));
            }
        }
    }

    pub fn current(&self) -> &Frame {
        &self.snapshot
    }

    pub fn move_to(&mut self, position: usize) {
        if position != self.position {
            self.position = position;
            self.snapshot = Arc::new(self.history[position].restore());
        }
    }

    pub fn at_latest(&self) -> bool {
        self.position + 1 == self.history.len()
    }

    /// Endpoints of the retained recording, independent of playback speed
    /// and of where the cursor is paused. A clock step can reverse timestamps.
    pub fn retained_ms(&self) -> Option<u64> {
        self.history
            .back()?
            .timestamp()
            .checked_sub(self.history.front()?.timestamp())
    }

    pub fn push(&mut self, frame: Arc<Frame>) {
        // Keep the selected activity stable when the user is looking further back.
        let anchor = if self.tab == Tab::Activity && (self.selected != 0 || self.inspect) {
            self.selected_event()
                .map(|e| (e.sequence, e.event.process.key(), e.event.kind))
        } else {
            None
        };
        self.store(frame);
        self.rebuild();
        if let Some(anchor) = anchor {
            if let Some(i) = self.events.iter().position(|&index| {
                let e = &self.log[index];
                (e.sequence, e.event.process.key(), e.event.kind) == anchor
            }) {
                self.selected = i;
            } else {
                self.inspect = false;
            }
        }
    }

    fn log_events(&mut self, timestamp: u64, events: &[Event]) {
        self.serial += 1;
        for event in events {
            if self.log.len() == MAX_EVENTS {
                self.log.pop_front();
            }
            self.log.push_back(LogEntry {
                sequence: self.serial,
                timestamp,
                event: event.clone(),
            });
        }
    }

    fn store(&mut self, frame: Arc<Frame>) {
        self.log_events(frame.timestamp_ms, &frame.events);
        if !self.view.folded.is_empty() {
            self.view.folded.retain(|&k| frame.lookup(k).is_some());
        }
        if let Some((key, _)) = self.details.as_ref()
            && self.current().lookup(*key).map(|p| &p.name) != frame.lookup(*key).map(|p| &p.name)
        {
            self.details = None;
        }
        let saved = Saved::capture(&frame, self.history.back());
        self.history_rows += saved.row_count();
        self.history.push_back(saved);
        if !self.paused || self.step {
            self.position = self.history.len() - 1;
            self.snapshot = frame;
        }
        self.step = false;
        // Keep the explanation visible as the window fills again after a burst.
        if self.history.len() >= self.history_limit {
            self.row_limited = false;
        }
        while self.history.len() > self.history_limit
            || (self.history.len() > 1 && self.history_rows > self.row_limit)
        {
            self.row_limited |= self.history.len() <= self.history_limit;
            let old = self.history.pop_front().unwrap();
            self.history_rows -= old.row_count();
            if self.position == 0 {
                self.snapshot = Arc::new(self.history[0].restore());
            } else {
                self.position -= 1;
            }
        }
        self.row_limited |= self.history_rows > self.row_limit;
    }

    pub fn rebuild(&mut self) {
        self.rows.clear();
        self.events.clear();
        if self.tab == Tab::Cores {
            let host = &self.current().host;
            self.selected = self
                .core_focus
                .and_then(|id| host.core_index(id))
                .or_else(|| {
                    host.cores
                        .iter()
                        .enumerate()
                        .filter_map(|(i, v)| Some((i, (*v)?)))
                        .max_by(|a, b| a.1.total_cmp(&b.1))
                        .map(|(i, _)| i)
                })
                .unwrap_or(0);
            if self.core_focus.is_none() && self.current().host.cores.iter().any(Option::is_some) {
                self.core_focus = self.core_id();
            }
        } else if self.tab == Tab::Activity {
            let serial = self.serial - (self.history.len() - self.position - 1) as u64;
            self.events.extend(
                self.log
                    .iter()
                    .enumerate()
                    .rev()
                    .filter_map(|(index, entry)| {
                        let p = &entry.event.process;
                        (entry.sequence <= serial
                            && (!self.view.suspicious || p.risk() > 0)
                            && self
                                .view
                                .filter
                                .matches(p, Some(entry.event.kind), p.rss_delta))
                        .then_some(index)
                    }),
            );
        } else {
            self.rows = self.view.rows(self.current(), self.baseline.as_deref());
            if let Some(key) = self.follow {
                if let Some(i) = self
                    .rows
                    .iter()
                    .position(|r| self.current().processes[r.index].key() == key)
                {
                    self.selected = i;
                } else {
                    self.follow = None;
                    self.inspect = false;
                    self.notice = Some(format!("PID {} is no longer visible", key.pid));
                }
            }
        }
        self.selected = self.selected.min(self.len().saturating_sub(1));
        if self.len() == 0 {
            self.inspect = false;
        }
    }

    pub fn len(&self) -> usize {
        match self.tab {
            Tab::Activity => self.events.len(),
            Tab::Cores => self.current().host.cores.len(),
            _ => self.rows.len(),
        }
    }

    pub fn core_id(&self) -> Option<u32> {
        let host = &self.current().host;
        (self.tab == Tab::Cores && self.selected < host.cores.len())
            .then(|| host.core_id(self.selected))
    }

    pub fn focus_core(&mut self, id: u32) {
        self.core_focus = Some(id);
        self.switch(Tab::Cores);
    }

    // Open the selected branch even if the parent or siblings have no findings.
    fn review_tree(&mut self) {
        let Some(p) = self.process() else {
            return;
        };
        let key = p.key();
        let root = self.current().parent(p).map_or(key, Process::key);
        self.view.filter = Filter::default();
        self.query.clear();
        self.view.folded.remove(&root);
        self.view.folded.remove(&key);
        self.view.root = Some(root);
        self.switch(Tab::Tree);
        if let Some(index) = self
            .rows
            .iter()
            .position(|r| self.current().processes[r.index].key() == key)
        {
            self.select(index);
            self.follow = Some(key);
        }
        self.notice =
            Some("Showing parent and siblings  ·  s shows all  ·  4 returns to Review".into());
    }

    pub fn open_process(&mut self, key: Key) {
        self.paused = true;
        self.step = false;
        self.view.root = None;
        self.query.clear();
        self.view.filter = Filter::default();
        self.switch(Tab::Processes);
        if let Some(i) = self
            .rows
            .iter()
            .position(|r| self.current().processes[r.index].key() == key)
        {
            self.select(i);
            self.toggle_inspector();
        }
    }

    pub fn jump_to(&mut self, position: usize) {
        if position >= self.history.len() {
            return;
        }
        self.paused = true;
        self.step = false;
        self.move_to(position);
        self.rebuild();
    }

    pub fn jump_peak(&mut self) {
        let Some(id) = self.core_id() else {
            return;
        };
        let peak = self
            .history
            .iter()
            .take(self.position + 1)
            .enumerate()
            .filter_map(|(i, f)| Some((i, f.host().load(id)?)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((index, pct)) = peak {
            self.jump_to(index);
            self.notice = Some(format!(
                "CPU {id} peak  {pct:.1}%  ·  v shows processes at this sample"
            ));
        } else {
            self.notice = Some("Waiting for a CPU reading".into());
        }
    }

    fn jump_spike(&mut self, forward: bool) {
        let has_spike = |&i: &usize| !self.history[i].host().spikes.is_empty();
        let index = if forward {
            (self.position + 1..self.history.len()).find(has_spike)
        } else {
            (0..self.position + usize::from(!self.paused))
                .rev()
                .find(has_spike)
        };
        if let Some(i) = index {
            let spike = *self.history[i]
                .host()
                .spikes
                .iter()
                .max_by(|a, b| a.rise().total_cmp(&b.rise()))
                .unwrap();
            self.core_focus = Some(spike.core);
            self.jump_to(i);
            self.notice = Some(format!(
                "CPU {}   {:.0}% → {:.0}%   +{:.0} pp   ·  , . step spikes  ·  Space resumes",
                spike.core,
                spike.previous_percent,
                spike.cpu_percent,
                spike.rise()
            ));
        } else {
            self.notice = Some(
                if forward {
                    "No later spike in history"
                } else {
                    "No earlier spike in history"
                }
                .into(),
            );
        }
    }

    pub fn visible_alerts(&self) -> impl Iterator<Item = (usize, &LogEntry)> {
        let serial = self.serial - (self.history.len() - 1 - self.position) as u64;
        self.log
            .iter()
            .enumerate()
            .rev()
            .filter(move |(_, e)| e.sequence <= serial && e.event.kind == EventKind::Alert)
    }

    pub fn show_alerts(&mut self, index: Option<usize>) {
        self.switch(Tab::Activity);
        self.query = "event:alert".into();
        self.view.filter = Filter::parse(&self.query).unwrap();
        self.reset_selection();
        self.rebuild();
        if let Some(i) = index.and_then(|i| self.events.iter().position(|&v| v == i)) {
            self.select(i);
            self.toggle_inspector();
        }
    }

    pub fn selected_event(&self) -> Option<&LogEntry> {
        self.events.get(self.selected).map(|&i| &self.log[i])
    }

    pub fn process(&self) -> Option<&Process> {
        if self.tab == Tab::Activity {
            self.selected_event().map(|e| &e.event.process)
        } else {
            self.rows
                .get(self.selected)
                .map(|row| &self.current().processes[row.index])
        }
    }

    pub fn details_key(&self) -> Option<Key> {
        if self.inspect
            && !self.thread_view
            && !self.replay
            && self.at_latest()
            && !self.paused
            && self.tab != Tab::Activity
        {
            self.process().map(Process::key)
        } else {
            None
        }
    }

    pub fn ensure_visible(&mut self, height: usize) {
        self.visible = height.max(1);
        self.offset = self
            .offset
            .min(self.len().saturating_sub(self.visible))
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(self.visible));
    }

    pub fn select(&mut self, index: usize) {
        self.detail_scroll = 0;
        self.selected = index.min(self.len().saturating_sub(1));
        if self.tab == Tab::Cores {
            self.core_focus = self.core_id();
        } else if self.tab.process_list() && (self.follow.is_some() || self.inspect) {
            self.follow = self.process().map(Process::key);
        }
    }

    pub fn move_by(&mut self, by: isize) {
        self.select(self.selected.saturating_add_signed(by));
    }

    fn reset_selection(&mut self) {
        self.follow = None;
        self.inspect = false;
        self.selected = 0;
        self.offset = 0;
        self.details = None;
    }

    pub fn switch(&mut self, tab: Tab) {
        if tab == Tab::Activity && self.context.is_some() {
            self.back_to_activity();
            return;
        }
        if self.tab == Tab::Activity && tab != Tab::Activity && self.query == "event:alert" {
            self.view.filter = Filter::default();
            self.query.clear();
        }
        if tab == Tab::Review && self.tab != Tab::Review {
            self.before_review = Some((self.view.sort, self.view.reverse));
            self.view.sort = Sort::Risk;
            self.view.reverse = false;
        } else if tab != Tab::Review
            && self.tab == Tab::Review
            && let Some((sort, reverse)) = self.before_review.take()
        {
            self.view.sort = sort;
            self.view.reverse = reverse;
        }
        self.tab = tab;
        if matches!(tab, Tab::Activity | Tab::Review) {
            self.view.root = None;
        }
        self.view.suspicious = tab == Tab::Review;
        self.view.tree = tab == Tab::Tree;
        self.reset_selection();
        self.rebuild();
    }

    pub fn sort(&mut self, sort: Sort) {
        if !self.tab.process_list() {
            return;
        }
        self.view.reverse = self.view.sort == sort && !self.view.reverse;
        self.view.sort = sort;
        self.selected = 0;
        self.rebuild();
    }

    pub fn thread_pid(&self) -> Option<u32> {
        if self.inspect && self.thread_view && !self.replay && self.tab != Tab::Activity {
            self.process().map(|p| p.pid)
        } else {
            None
        }
    }

    fn toggle_threads(&mut self) {
        if !self.tab.process_list() {
            return;
        }
        if !self.inspect {
            self.toggle_inspector();
        }
        if self.inspect {
            self.thread_view = !self.thread_view;
            self.detail_scroll = 0;
        }
    }

    pub fn toggle_inspector(&mut self) {
        if self.tab == Tab::Cores {
            self.jump_peak();
            return;
        }
        self.thread_view = false;
        self.detail_scroll = 0;
        self.inspect = !self.inspect && self.process().is_some();
        if self.tab != Tab::Activity {
            self.follow = self.inspect.then(|| self.process().unwrap().key());
        }
        self.details = None;
    }

    fn jump_to_parent(&mut self) {
        let key = self
            .process()
            .and_then(|p| self.current().parent(p))
            .map(Process::key);
        if let Some(i) = self
            .rows
            .iter()
            .position(|r| Some(self.current().processes[r.index].key()) == key)
        {
            self.select(i);
        } else {
            self.notice = Some("No visible parent".into());
        }
    }

    pub fn toggle_fold(&mut self) {
        if self.tab == Tab::Tree && self.rows.get(self.selected).is_some_and(|r| r.has_children) {
            let key = self.process().unwrap().key();
            if !self.view.folded.remove(&key) {
                self.view.folded.insert(key);
            }
            self.rebuild();
        }
    }

    fn toggle_branch(&mut self) {
        if !self.tab.process_list() {
            return;
        }
        let selected = self.process().map(Process::key);
        if self.view.root.take().is_none()
            && let Some(root) = selected
        {
            self.view.root = Some(root);
            self.view.folded.remove(&root);
        }
        self.rebuild();
        if let Some(i) = self
            .rows
            .iter()
            .position(|row| Some(self.current().processes[row.index].key()) == selected)
        {
            self.select(i);
        }
    }

    pub fn in_context(&self) -> bool {
        self.context.is_some()
    }

    fn position_of(&self, serial: u64) -> Option<usize> {
        let offset = usize::try_from(self.serial.checked_sub(serial)?).ok()?;
        self.history.len().checked_sub(offset.checked_add(1)?)
    }

    fn open_event(&mut self) {
        let Some(entry) = self.selected_event() else {
            return;
        };
        let key = entry.event.process.key();
        // A disappearance refers to the last frame that still contained the process.
        let serial = entry
            .sequence
            .saturating_sub(u64::from(entry.event.kind == EventKind::Gone));
        let Some(target) = self
            .position_of(serial)
            .filter(|&i| self.history[i].metrics(key).is_some())
        else {
            self.notice = Some("Snapshot outside history · Enter shows the saved event".into());
            return;
        };
        self.paused = true;
        self.step = false;
        self.context = Some(ActivityPosition {
            serial: self.serial - (self.history.len() - 1 - self.position) as u64,
            selected: self.selected,
            query: std::mem::take(&mut self.query),
            filter: std::mem::take(&mut self.view.filter),
        });
        self.move_to(target);
        self.switch(Tab::Processes);
        if let Some(i) = self
            .rows
            .iter()
            .position(|r| self.current().processes[r.index].key() == key)
        {
            self.select(i);
            self.toggle_inspector();
        }
    }

    fn back_to_activity(&mut self) {
        let Some(saved) = self.context.take() else {
            return;
        };
        self.query = saved.query;
        self.view.filter = saved.filter;
        if let Some(i) = self.position_of(saved.serial) {
            self.move_to(i);
        }
        self.switch(Tab::Activity);
        self.select(saved.selected);
    }

    fn toggle_watch(&mut self) {
        if self.replay {
            self.notice = Some("Watches are available during live collection".into());
        } else if self.watch.take().is_some() {
            self.notice = Some("Watch cleared".into());
        } else {
            match self.query.parse::<Watch>() {
                Ok(watch) => {
                    self.watch = Some(watch);
                    self.notice =
                        Some("Watch armed · Esc clears the filter · w stops watching".into());
                }
                Err(why) => self.notice = Some(why),
            }
        }
    }

    fn pause(&mut self) {
        if self.eof && self.at_latest() {
            self.notice = Some("End of recording · ← steps back".into());
            return;
        }
        if self.in_context() {
            self.back_to_activity();
        }
        self.paused = !self.paused;
        self.step = false;
        if !self.paused && !self.replay {
            self.move_to(self.history.len() - 1);
            self.rebuild();
        }
    }

    pub fn seek(&mut self, forward: bool) {
        self.paused = true;
        if forward && self.at_latest() {
            self.step = !self.eof;
        } else {
            self.move_to(if forward {
                self.position + 1
            } else {
                self.position.saturating_sub(1)
            });
            self.step = false;
            self.rebuild();
        }
    }

    pub fn paste(&mut self, text: &str) {
        if let Some(editor) = &mut self.editor {
            let available = 512usize.saturating_sub(editor.text.chars().count());
            editor
                .text
                .extend(text.chars().filter(|c| !c.is_control()).take(available));
            self.edit_changed();
        }
    }

    fn edit_changed(&mut self) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        match Filter::parse(&editor.text) {
            Ok(filter) => {
                editor.error = None;
                self.view.filter = filter;
                self.reset_selection();
                self.rebuild();
            }
            Err(error) => editor.error = Some(error),
        }
    }

    fn edit_key(&mut self, key: KeyEvent) {
        let editor = self.editor.as_mut().unwrap();
        match key.code {
            KeyCode::Esc => {
                self.editor = None;
                self.view.filter = Filter::parse(&self.query).unwrap_or_default();
                self.rebuild();
                return;
            }
            KeyCode::Enter => {
                if editor.error.is_none() {
                    self.query = clean(&self.editor.take().unwrap().text).into();
                }
                return;
            }
            KeyCode::Backspace => {
                editor.text.pop();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                editor.text.clear()
            }
            KeyCode::Char(c) if !c.is_control() && editor.text.len() < 512 => editor.text.push(c),
            _ => return,
        }
        self.edit_changed();
    }

    pub fn key(&mut self, key: KeyEvent) {
        use KeyCode::*;
        self.notice = None;
        if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, Char('c' | 'C')) {
            self.quit = true;
            return;
        }
        if self.editor.is_some() {
            self.edit_key(key);
            return;
        }
        if self.help {
            match key.code {
                Down | Char('j') => self.help_scroll = self.help_scroll.saturating_add(1),
                Up | Char('k') => self.help_scroll = self.help_scroll.saturating_sub(1),
                Esc | Char('?' | 'q') | F(1) => self.help = false,
                _ => {}
            }
            return;
        }
        match key.code {
            Char('q') | F(10) => self.quit = true,
            Char('?') | F(1) => {
                self.help = true;
                self.help_scroll = 0;
            }
            Esc | Char('v') if self.in_context() => self.back_to_activity(),
            Char('v') if self.tab == self::Tab::Review => self.review_tree(),
            Char('v') if self.tab == self::Tab::Cores => {
                self.paused = true;
                self.step = false;
                self.view.sort = Sort::Cpu;
                self.view.reverse = false;
                self.switch(self::Tab::Processes);
            }
            Char('v') => self.open_event(),
            Char(',') => self.jump_spike(false),
            Char('.') => self.jump_spike(true),
            Char('A') => self.show_alerts(None),
            Esc if self.inspect => self.toggle_inspector(),
            Esc if !self.query.is_empty() => {
                self.view.filter = Filter::default();
                self.query.clear();
                self.reset_selection();
                self.rebuild();
            }
            Esc if self.view.root.is_some() => self.toggle_branch(),
            Esc => {
                self.follow = None;
                self.notice = None;
            }
            Char('/') | F(3) => {
                if self.tab == self::Tab::Cores {
                    self.switch(self::Tab::Processes);
                }
                self.editor = Some(Editor {
                    text: self.query.clone(),
                    error: None,
                })
            }
            Char(' ') => self.pause(),
            Left => self.seek(false),
            Right => self.seek(true),
            Char('+' | '=') => self.interval_ms = (self.interval_ms / 2).max(50),
            Char('-') => self.interval_ms = (self.interval_ms * 2).min(60000),
            Up | Char('k') => self.move_by(-1),
            Down | Char('j') => self.move_by(1),
            PageDown => self.move_by(self.visible as isize),
            PageUp => self.move_by(-(self.visible as isize)),
            Char('g') | Home => self.select(0),
            Char('G') | End => self.select(usize::MAX),
            Enter if self.inspect && self.thread_view => self.toggle_threads(),
            Enter => self.toggle_inspector(),
            Char('T') => self.toggle_threads(),
            KeyCode::Tab => self.switch(self.tab.next(false)),
            BackTab => self.switch(self.tab.next(true)),
            Char('1') => self.switch(self::Tab::Processes),
            Char('2') => self.switch(self::Tab::Tree),
            Char('3') => self.switch(self::Tab::Activity),
            Char('4') => self.switch(self::Tab::Review),
            Char('5') => self.switch(self::Tab::Cores),
            Char('t') | F(5) => self.switch(if self.tab == self::Tab::Tree {
                self::Tab::Processes
            } else {
                self::Tab::Tree
            }),
            Char('e') => self.switch(if self.tab == self::Tab::Activity {
                self::Tab::Processes
            } else {
                self::Tab::Activity
            }),
            Char('w') => self.toggle_watch(),
            Char('z') => self.toggle_fold(),
            Char('s') => self.toggle_branch(),
            Char('u') => self.jump_to_parent(),
            Char('[') if self.inspect => self.detail_scroll = self.detail_scroll.saturating_sub(1),
            Char(']') if self.inspect => self.detail_scroll = self.detail_scroll.saturating_add(1),
            Char('h') if self.compact => {
                self.compact = false;
                self.show_cores = true;
            }
            Char('h') => self.show_cores = !self.show_cores,
            Char('H') => self.compact = !self.compact,
            Char('b') if self.tab.process_list() => {
                self.baseline = if self.baseline.is_none() {
                    Some(self.snapshot.clone())
                } else {
                    None
                };
                self.rebuild();
            }
            Char('f') if self.tab.process_list() => {
                self.follow = if self.follow.is_some() {
                    self.inspect = false;
                    None
                } else {
                    self.process().map(Process::key)
                };
            }
            Char('c') => self.sort(Sort::Cpu),
            Char('l') => self.sort(Sort::Rise),
            Char('m') => self.sort(Sort::Mem),
            Char('i') => self.sort(Sort::Io),
            Char('p') => self.sort(Sort::Pid),
            Char('a') => self.sort(Sort::Age),
            Char('d') => self.sort(Sort::Growth),
            Char('n') => self.sort(Sort::Name),
            Char('x') => self.sort(Sort::Risk),
            Char('r') if self.tab.process_list() => {
                self.view.reverse = !self.view.reverse;
                self.selected = 0;
                self.rebuild();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::fixture;
    use clap::Parser;

    fn app() -> App {
        let args = Args::parse_from(["rustymon", "--history", "3"]);
        App::new(
            &args,
            View::default(),
            Arc::new(fixture(&[(1, 0), (2, 1), (3, 1)])),
            Context::default(),
        )
    }

    fn press(app: &mut App, code: KeyCode) {
        app.key(KeyEvent::new(code, KeyModifiers::empty()));
    }

    #[test]
    fn three_hundred_tasks_share_the_budget_with_eight_cpu_rows() {
        let pids: Vec<_> = (1..=300).map(|i| (i, 0)).collect();
        let mut frame = fixture(&pids);
        frame.host.cores = vec![Some(40.0); 8];
        for (limit, count, ms, capped) in [
            (32_768, 106, 52_500, true),
            (200_000, 600, 299_500, false),
            (100, 1, 0, true),
        ] {
            let args = Args::parse_from([
                "rustymon",
                "--history",
                "600",
                "--history-rows",
                &limit.to_string(),
            ]);
            let mut a = App::new(
                &args,
                View::default(),
                Arc::new(frame.clone()),
                Context::default(),
            );
            for _ in 1..=600 {
                frame.timestamp_ms += 500;
                a.push(Arc::new(frame.clone()));
            }
            assert_eq!(a.history.len(), count);
            assert_eq!(a.history_rows, 308 * count);
            assert_eq!(a.retained_ms(), Some(ms));
            assert_eq!(a.row_limited, capped);
            assert_eq!(a.current().timestamp_ms, frame.timestamp_ms);
            a.jump_to(0);
            assert_eq!(a.retained_ms(), Some(ms));
        }
    }

    #[test]
    fn reverse_prefill_stops_at_the_row_limit_and_keeps_event_order() {
        let frames: Vec<_> = (0..100)
            .map(|i| {
                let mut frame = fixture(&[(1, 0), (2, 1)]);
                frame.timestamp_ms += i * 500;
                frame.processes[1].age_secs = i / 2;
                frame
                    .events
                    .push(Event::new(EventKind::Watch, frame.processes[1].clone()));
                Arc::new(frame)
            })
            .collect();
        for (count, budget, retained, visited, capped) in [
            (100, 21, 3, 4, true),
            (3, 50, 3, 3, false),
            (2, 14, 2, 2, false),
            (100, 1, 1, 1, true),
            (100, 1000, 100, 100, false),
        ] {
            let args = Args::parse_from([
                "rustymon",
                "--history",
                &count.to_string(),
                "--history-rows",
                &budget.to_string(),
                "--events",
            ]);
            let mut context = Context::default();
            let mut seen = 0;
            for frame in frames.iter().rev() {
                seen += 1;
                if !context.prepend(frame, count, budget) {
                    break;
                }
            }
            assert_eq!(seen, visited);
            let mut app = App::new(&args, View::default(), frames[99].clone(), context);
            assert_eq!(app.history.len(), retained);
            assert_eq!(app.history_rows, retained * 7);
            assert_eq!(app.row_limited, capped);
            assert_eq!(
                app.selected_event().unwrap().timestamp,
                frames[99].timestamp_ms
            );
            app.jump_to(0);
            let oldest = &frames[100 - retained];
            assert_eq!(app.current().processes, oldest.processes);
            assert_eq!(app.events.len(), 1);
            assert_eq!(app.selected_event().unwrap().timestamp, oldest.timestamp_ms);
        }
    }

    #[test]
    fn actual_times_survive_interval_changes_and_clock_reversal() {
        let mut a = app();
        let mut f = a.current().clone();
        f.timestamp_ms += 110;
        a.push(Arc::new(f.clone()));
        f.timestamp_ms += 1199;
        a.push(Arc::new(f.clone()));
        a.interval_ms = 50;
        assert_eq!(a.retained_ms(), Some(1309));
        f.timestamp_ms -= 3000;
        a.push(Arc::new(f));
        assert_eq!(a.retained_ms(), None);
    }

    #[test]
    fn core_peak_and_spike_navigation_track_os_id_and_pause_on_the_sample() {
        use crate::model::CoreSpike;
        let mut a = app();
        for (n, load) in [98.0, 42.0, 91.0].into_iter().enumerate() {
            let mut frame = fixture(&[(1, 0), (2, 1)]);
            frame.timestamp_ms += n as u64 * 500;
            frame.host.core_ids = vec![0, 3];
            frame.host.cores = vec![Some(40.0), Some(load)];
            if load >= 90.0 {
                frame.host.spikes.push(CoreSpike {
                    core: 3,
                    previous_percent: 30.0,
                    cpu_percent: load,
                });
            }
            a.push(Arc::new(frame));
        }
        assert!(a.show_cores);
        press(&mut a, KeyCode::Char('5'));
        assert_eq!(a.core_id(), Some(3));
        assert_eq!(a.len(), 2);
        assert!(a.process().is_none());
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.position, 0);
        assert!(a.paused && !a.step);
        press(&mut a, KeyCode::Char('.'));
        assert_eq!(a.position, 2);
        press(&mut a, KeyCode::Char(','));
        assert_eq!(a.position, 0);
        assert_eq!(a.core_id(), Some(3));
        press(&mut a, KeyCode::Char('v'));
        assert_eq!(a.tab, Tab::Processes);
        assert_eq!(a.process().unwrap().pid, 2);
        assert!(a.paused);
    }

    #[test]
    fn review_preserves_sort_and_links_to_alert_history_and_details() {
        use crate::model::{Assessment, Finding};
        let mut a = app();
        a.sort(Sort::Name);
        let mut frame = fixture(&[(1, 0), (2, 1)]);
        frame.processes[1].assessment = Some(Box::new(Assessment {
            score: 30,
            findings: vec![Finding {
                rule: "temp-image".into(),
                score: 30,
                reason: "Temp".into(),
            }],
        }));
        frame.events.push(Event {
            kind: EventKind::Alert,
            process: frame.processes[1].clone(),
            new_rules: vec!["temp-image".into()],
        });
        a.push(Arc::new(frame));
        press(&mut a, KeyCode::Char('4'));
        assert_eq!(a.len(), 1);
        assert_eq!(a.view.sort, Sort::Risk);
        assert_eq!(a.process().unwrap().pid, 2);
        assert_eq!(a.visible_alerts().count(), 1);
        press(&mut a, KeyCode::Char('v'));
        assert_eq!(a.tab, Tab::Tree);
        assert_eq!(a.len(), 2);
        assert_eq!(a.process().unwrap().pid, 2);
        assert_eq!(a.view.root.unwrap().pid, 1);
        press(&mut a, KeyCode::Char('4'));
        press(&mut a, KeyCode::Char('A'));
        assert_eq!(a.tab, Tab::Activity);
        assert_eq!(
            a.selected_event().unwrap().event.trigger().unwrap().score,
            30
        );
        press(&mut a, KeyCode::Char('v'));
        assert_eq!(a.process().unwrap().pid, 2);
        assert_eq!(a.view.sort, Sort::Name);
        assert!(a.inspect && a.paused);
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.tab, Tab::Activity);
        assert_eq!(a.query, "event:alert");
        press(&mut a, KeyCode::Esc);
        press(&mut a, KeyCode::Char('1'));
        assert_eq!(a.len(), 2);
        assert!(!a.view.suspicious);
    }

    #[test]
    fn all_tabs_cycle_in_both_directions() {
        let mut tab = Tab::Processes;
        for expected in Tab::ALL {
            assert_eq!(tab, expected);
            tab = tab.next(false);
        }
        assert_eq!(tab, Tab::Processes);
        for expected in Tab::ALL.into_iter().rev() {
            tab = tab.next(true);
            assert_eq!(tab, expected);
        }
    }

    #[test]
    fn selection_follows_instance_and_stops_on_reuse() {
        let mut a = app();
        assert_eq!(a.process().unwrap().pid, 3);
        press(&mut a, KeyCode::Enter);
        assert!(a.inspect);
        let key = a.details_key().unwrap();
        let mut current = a.current().clone();
        current.processes[2].cpu_percent = Some(0.0);
        a.push(Arc::new(current.clone()));
        assert_eq!(a.selected, 2);
        assert_eq!(a.process().unwrap().key(), key);
        current.processes[2].start_id += 1;
        a.push(Arc::new(current));
        assert!(!a.inspect);
        assert_eq!(a.follow, None);
        assert!(a.notice.is_some());
    }

    #[test]
    fn branch_preserves_selection_until_exit_and_clears_on_escape() {
        let mut a = app();
        press(&mut a, KeyCode::Char('s'));
        assert_eq!(a.len(), 1);
        assert_eq!(a.process().unwrap().pid, 3);
        a.switch(Tab::Tree);
        assert_eq!(a.len(), 1);
        let mut changed = a.current().clone();
        changed.processes[2].start_id += 1;
        a.push(Arc::new(changed));
        assert_eq!(a.len(), 0);
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.len(), 3);
    }

    #[test]
    fn past_frames_hide_future_events_and_never_query_the_current_os() {
        let mut a = app();
        for id in 1..5 {
            let mut f = fixture(&[(id, 0)]);
            f.timestamp_ms = id as u64;
            f.events
                .push(Event::new(EventKind::Seen, f.processes[0].clone()));
            a.push(Arc::new(f));
        }
        assert_eq!(a.history.len(), 3);
        a.seek(false);
        assert_eq!(a.current().timestamp_ms, 3);
        a.toggle_inspector();
        assert!(a.details_key().is_none());
        a.switch(Tab::Activity);
        assert_eq!(a.selected_event().unwrap().timestamp, 3);
        assert_eq!(a.len(), 3);
        a.seek(false);
        a.seek(false);
        assert_eq!(a.selected_event().unwrap().timestamp, 2);
        a.pause();
        assert!(a.at_latest());
        assert_eq!(a.current().timestamp_ms, 4);
        a.switch(Tab::Processes);
        a.replay = true;
        a.toggle_inspector();
        assert!(a.details_key().is_none());
    }

    #[test]
    fn pause_while_a_request_is_pending_does_not_advance_until_step() {
        let mut a = app();
        let first = a.current().timestamp_ms;
        a.pause();
        let mut f = fixture(&[(1, 0)]);
        f.timestamp_ms = 23;
        a.push(Arc::new(f.clone()));
        assert_eq!(a.current().timestamp_ms, first);
        a.seek(true);
        assert_eq!(a.current().timestamp_ms, 23);
        assert!(a.paused);
        a.seek(true);
        assert!(a.step);
        f.timestamp_ms = 42;
        a.push(Arc::new(f));
        assert_eq!(a.current().timestamp_ms, 42);
        assert!(a.paused && !a.step);
    }

    #[test]
    fn editing_invalid_filters_is_reversible() {
        let mut a = app();
        press(&mut a, KeyCode::Char('/'));
        a.paste("pid:2");
        assert_eq!(a.len(), 1);
        press(&mut a, KeyCode::Enter);
        press(&mut a, KeyCode::Char('/'));
        a.paste(" mem>");
        press(&mut a, KeyCode::Enter);
        assert!(a.editor.as_ref().unwrap().error.is_some());
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.process().unwrap().pid, 2);
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.len(), 3);
        press(&mut a, KeyCode::Char('/'));
        a.paste("nothing");
        a.toggle_inspector();
        assert_eq!(a.len(), 0);
        assert!(!a.inspect);
    }

    #[test]
    fn baseline_survives_history_eviction_and_can_be_cleared() {
        let mut a = app();
        press(&mut a, KeyCode::Char('b'));
        for _ in 0..8 {
            let mut f = a.current().clone();
            f.processes[0].rss_bytes += 100;
            a.push(Arc::new(f));
        }
        a.sort(Sort::Growth);
        assert_eq!(a.rows[0].growth, Some(800));
        press(&mut a, KeyCode::Char('b'));
        assert!(a.rows[0].growth.is_none());
    }
    #[test]
    fn jump_from_gone_event_checks_identity_and_restores_the_activity_filter() {
        let mut a = app();
        let gone = a.current().processes[1].clone();
        let mut f = fixture(&[(1, 0), (2, 1)]);
        f.processes[1].start_id = 2;
        f.events.push(Event::new(EventKind::Gone, gone.clone()));
        a.push(Arc::new(f));
        a.switch(Tab::Activity);
        press(&mut a, KeyCode::Char('/'));
        a.paste("event:gone");
        press(&mut a, KeyCode::Enter);
        press(&mut a, KeyCode::Char('v'));
        assert_eq!(a.tab, Tab::Processes);
        assert!(a.paused && a.in_context());
        assert_eq!(a.process().unwrap().key(), gone.key());
        assert!(a.details_key().is_none());
        press(&mut a, KeyCode::Esc);
        assert_eq!(a.tab, Tab::Activity);
        assert_eq!(a.query, "event:gone");
        assert_eq!(a.len(), 1);
        assert!(a.at_latest());
    }
}
