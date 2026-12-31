//! Draw only visible rows into Ratatui's diffed buffer. The hit map is produced
//! from the same geometry as the displayed cells, including after a resize.
mod charts;
mod cores;
mod dashboard;
mod inspector;
mod review;
mod table;

use std::sync::LazyLock;

use compact_str::{CompactString, format_compact};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    widgets::Clear,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::app::{App, Tab};
use crate::{
    format::{age, bytes, delta, percent, points, rate, utc},
    model::{EventKind, Key, Process, clean},
    view::Sort,
};

pub(super) const BASE: Color = Color::Rgb(12, 17, 27);
pub(super) const PANEL: Color = Color::Rgb(18, 26, 40);
pub(super) const HEADER: Color = Color::Rgb(31, 44, 64);
pub(super) const FOCUS: Color = Color::Rgb(23, 66, 77);
pub(super) const FG: Color = Color::Rgb(225, 234, 246);
pub(super) const DIM: Color = Color::Rgb(151, 171, 195);
pub(super) const MUTE: Color = Color::Rgb(82, 104, 132);
pub(super) const GREEN: Color = Color::Rgb(75, 230, 193);
pub(super) const BLUE: Color = Color::Rgb(107, 185, 255);
pub(super) const AMBER: Color = Color::Rgb(255, 199, 104);
pub(super) const CORAL: Color = Color::Rgb(255, 125, 117);
pub(super) const VIOLET: Color = Color::Rgb(189, 157, 255);
pub(super) const BORDER: Color = Color::Rgb(49, 69, 94);
pub(super) const SHADE: Color = Color::Rgb(26, 89, 91);
const STRIPE: Color = Color::Rgb(15, 22, 34);

fn risk_color(score: u8) -> Color {
    match score {
        70.. => CORAL,
        40.. => AMBER,
        1.. => BLUE,
        0 => MUTE,
    }
}

pub(super) static NO_COLOR: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()));

fn fg(color: Color) -> Style {
    Style::new().fg(color)
}
fn bold(color: Color) -> Style {
    fg(color).add_modifier(Modifier::BOLD)
}
fn heat(value: Option<f32>) -> Color {
    match value {
        Some(v) if v >= 80.0 => CORAL,
        Some(v) if v >= 40.0 => AMBER,
        Some(v) if v > 0.0 => GREEN,
        _ => DIM,
    }
}

/// The time span matters more than the count, especially when the row
/// budget shortens history. Don't truncate one value into a different one.
fn history_status(app: &App, width: u16) -> (CompactString, Style) {
    let frame = app.current();
    let mut result = CompactString::default();
    let mut add = |text: &str| {
        let gap = if result.is_empty() { 0 } else { 2 };
        if result.len() + gap + text.len() <= usize::from(width) {
            if gap != 0 {
                result.push_str("  ");
            }
            result.push_str(text);
        }
    };
    let span = app
        .retained_ms()
        .map(crate::format::span)
        .unwrap_or_else(|| "?".into());
    add(&format_compact!("rewind {span}"));
    if app.row_limited {
        add("row cap");
    }
    if frame.host.skipped > 0 {
        add(&format_compact!("{} skipped", frame.host.skipped));
    }
    if app.paused || app.replay || app.tab == Tab::Cores {
        add(&format_compact!(
            "{}/{}",
            app.position + 1,
            app.history.len()
        ));
    }
    add(&format_compact!(
        "scan {:.2}ms",
        frame.scan_us as f64 / 1000.0
    ));
    if !app.paused && width >= 60 {
        add(frame.platform.label());
    }
    (
        result,
        fg(if frame.host.skipped > 0 || app.row_limited {
            AMBER
        } else {
            DIM
        }),
    )
}

struct Screen<'a>(&'a mut Buffer);

impl Screen<'_> {
    fn put(&mut self, x: u16, y: u16, width: u16, text: impl AsRef<str>, style: Style) -> u16 {
        if y >= self.0.area.bottom() || x >= self.0.area.right() || width == 0 {
            return x;
        }
        self.0.set_stringn(x, y, text, width as usize, style).0
    }

    fn clipped(&mut self, x: u16, y: u16, width: u16, value: impl AsRef<str>, style: Style) {
        if width == 0 {
            return;
        }
        let text = value.as_ref();
        let truncated = text.width() > width as usize;
        self.put(x, y, width - u16::from(truncated), text, style);
        if truncated {
            self.cell(x + width - 1, y, "…", fg(DIM));
        }
    }

    fn right(&mut self, x: u16, y: u16, width: u16, text: impl AsRef<str>, style: Style) {
        let len = text.as_ref().width().min(width as usize) as u16;
        self.put(x + width - len, y, len, text, style);
    }

    // These plotting symbols are all exactly one terminal cell wide.
    fn cell(&mut self, x: u16, y: u16, symbol: &'static str, style: Style) {
        if let Some(cell) = self.0.cell_mut((x, y)) {
            cell.set_symbol(symbol).set_style(style);
        }
    }

    fn fill(&mut self, x: u16, y: u16, width: u16, symbol: &'static str, style: Style) {
        for i in x..x.saturating_add(width) {
            self.cell(i, y, symbol, style);
        }
    }

    fn card(&mut self, rect: Rect, title: &str, color: Color) -> Rect {
        if rect.height < 3 || rect.width < 6 {
            return rect;
        }
        let (l, r, t, b) = (rect.x, rect.right() - 1, rect.y, rect.bottom() - 1);
        let stroke = fg(BORDER);
        self.0.set_style(rect, fg(FG).bg(PANEL));
        self.fill(l + 1, t, rect.width - 2, "─", stroke);
        self.fill(l + 1, b, rect.width - 2, "─", stroke);
        for y in t + 1..b {
            self.cell(l, y, "│", stroke);
            self.cell(r, y, "│", stroke);
        }
        for (x, y, glyph) in [(l, t, "╭"), (r, t, "╮"), (l, b, "╰"), (r, b, "╯")] {
            self.cell(x, y, glyph, stroke);
        }
        self.put(
            l + 2,
            t,
            rect.width - 4,
            format_compact!(" {title} "),
            bold(color),
        );
        Rect::new(l + 2, t + 1, rect.width - 4, rect.height - 2)
    }

    fn strip(&mut self, x: u16, y: u16, width: u16, bg: Color) {
        self.0
            .set_style(Rect::new(x, y, width, 1), Style::new().bg(bg));
    }
}

#[derive(Default)]
pub struct HitMap {
    tabs: Vec<(Rect, Tab)>,
    cpus: Vec<(Rect, u32)>,
    alerts: Vec<(Rect, usize)>,
    processes: Vec<(Rect, Key)>,
    times: Vec<(Rect, usize)>,
    spikes: Vec<(Rect, usize, u32)>,
    columns: Vec<(Rect, Sort)>,
    body: Rect,
    inspector: Rect,
}

impl HitMap {
    pub fn click(&self, app: &mut App, mouse: MouseEvent) {
        if app.editor.is_some() {
            return;
        }
        let point = Position::new(mouse.column, mouse.row);
        let scroll = match mouse.kind {
            MouseEventKind::ScrollDown => 3,
            MouseEventKind::ScrollUp => -3,
            _ => 0,
        };
        if app.help {
            app.help_scroll = app.help_scroll.saturating_add_signed(scroll);
        } else if scroll != 0 {
            if self.inspector.contains(point) {
                app.detail_scroll = app.detail_scroll.saturating_add_signed(scroll);
            } else {
                app.move_by(scroll);
            }
        } else if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            app.notice = None;
            if let Some((_, tab)) = self.tabs.iter().find(|(r, _)| r.contains(point)) {
                app.switch(*tab);
            } else if let Some((_, index, id)) =
                self.spikes.iter().find(|(r, _, _)| r.contains(point))
            {
                app.jump_to(*index);
                app.focus_core(*id);
            } else if let Some((_, index)) = self.alerts.iter().find(|(r, _)| r.contains(point)) {
                app.show_alerts(Some(*index));
            } else if let Some((_, id)) = self.cpus.iter().find(|(r, _)| r.contains(point)) {
                app.focus_core(*id);
            } else if let Some((_, index)) = self.times.iter().find(|(r, _)| r.contains(point)) {
                app.jump_to(*index);
            } else if let Some((_, key)) = self.processes.iter().find(|(r, _)| r.contains(point)) {
                app.open_process(*key);
            } else if let Some((_, sort)) = self.columns.iter().find(|(r, _)| r.contains(point)) {
                app.sort(*sort);
            } else if self.body.contains(point) {
                let index = app.offset + usize::from(mouse.row - self.body.top());
                if index < app.len() {
                    if index == app.selected {
                        app.toggle_inspector();
                    } else {
                        app.select(index);
                    }
                }
            }
        }
    }
}

pub fn draw(buffer: &mut Buffer, app: &mut App) -> HitMap {
    let area = buffer.area;
    let (w, h) = (area.width, area.height);
    let mut hit = HitMap::default();
    let mut screen = Screen(buffer);
    screen.0.set_style(area, fg(FG).bg(BASE));
    if w < 32 || h < 7 {
        screen.put(0, 0, w, "RustyMon · resize to 32×7", bold(AMBER));
        screen.put(0, 1, w, "q quit", fg(DIM));
    } else {
        let mut top = dashboard::draw(&mut screen, app, area, &mut hit);
        let mut bottom = h - 1;
        let mut right = w;
        if app.inspect && app.process().is_some() {
            let side = w >= 122 && h >= 21;
            hit.inspector = if side {
                let width = (w / 3).clamp(42, 64);
                right = w - width;
                Rect::new(right, top, width, bottom - top)
            } else {
                let height = (bottom - top).saturating_sub(2).min(10);
                bottom -= height;
                Rect::new(0, bottom, w, height)
            };
            inspector::draw(&mut screen, app, hit.inspector, side);
        }
        let header = Rect::new(0, top, right, 1);
        top += 1;
        hit.body = Rect::new(0, top, right, bottom.saturating_sub(top));
        app.ensure_visible(hit.body.height as usize);
        match app.tab {
            Tab::Cores => cores::draw(&mut screen, app, header, &mut hit),
            Tab::Review => review::draw(&mut screen, app, header, &mut hit),
            _ => table::draw(&mut screen, app, header, &mut hit),
        }
        footer(&mut screen, app, w, h - 1);
        if app.help {
            help(&mut screen, app, area);
        }
    }
    if *NO_COLOR {
        for cell in &mut screen.0.content {
            if matches!(
                cell.bg,
                FOCUS | HEADER | GREEN | AMBER | CORAL | BLUE | VIOLET
            ) {
                cell.modifier.insert(Modifier::REVERSED);
            }
            cell.bg = Color::Reset;
            cell.fg = Color::Reset;
        }
    }
    hit
}

fn footer(s: &mut Screen, app: &App, w: u16, y: u16) {
    s.strip(0, y, w, PANEL);
    if let Some(editor) = &app.editor {
        let hint = editor
            .error
            .as_deref()
            .unwrap_or("Enter apply · Esc cancel");
        let hint_width = if w >= 60 {
            (hint.width() as u16).min(w / 2)
        } else {
            0
        };
        let width = w.saturating_sub(hint_width + 5);
        let text = clean(&editor.text);
        let mut used = 0;
        let mut start = text.len();
        for (i, c) in text.char_indices().rev() {
            used += c.width().unwrap_or(0);
            if used > width as usize {
                break;
            }
            start = i;
        }
        s.put(1, y, 2, "/ ", bold(GREEN));
        let end = s.put(3, y, width, &text[start..], fg(FG));
        s.put(
            end,
            y,
            1,
            " ",
            fg(BASE).bg(if editor.error.is_some() { CORAL } else { GREEN }),
        );
        s.right(
            w - hint_width - 1,
            y,
            hint_width,
            clean(hint),
            fg(if editor.error.is_some() { CORAL } else { DIM }),
        );
        return;
    }
    if let Some(message) = &app.notice {
        s.put(1, y, w - 2, message, fg(AMBER));
        return;
    }
    let keys = if app.in_context() {
        vec![
            ("Esc", "Back to activity"),
            ("↑↓", "Select"),
            ("[ ]", "Scroll"),
            ("←→", "History"),
        ]
    } else if app.tab == Tab::Cores {
        vec![
            ("↑↓", "Core"),
            ("Enter", "Go to peak"),
            (", .", "Spikes"),
            ("v", "Processes"),
            ("←→", "History"),
            ("Space", if app.paused { "Resume" } else { "Pause" }),
            ("Tab", "View"),
        ]
    } else if app.tab == Tab::Review && !app.inspect {
        vec![
            ("Enter", "Inspect"),
            ("v", "Tree context"),
            ("A", "Alert history"),
            ("/", "Filter"),
            ("x", "Risk"),
            ("s", "Branch"),
            ("Space", if app.paused { "Resume" } else { "Pause" }),
            ("Tab", "View"),
        ]
    } else if app.tab == Tab::Activity {
        vec![
            ("v", "Jump to snapshot"),
            ("↵", "Inspect"),
            ("/", "Filter"),
            ("Space", if app.paused { "Resume" } else { "Pause" }),
            ("Tab", "View"),
        ]
    } else if app.inspect {
        vec![
            ("Esc", "Close"),
            ("↑↓", "Select"),
            ("[ ]", "Scroll"),
            (
                "T",
                if app.thread_view {
                    "Overview"
                } else {
                    "Threads"
                },
            ),
            ("←→", "History"),
            ("Space", if app.paused { "Resume" } else { "Pause" }),
            ("/", "Filter"),
        ]
    } else {
        vec![
            ("/", "Filter"),
            ("↵", "Inspect"),
            (
                "s",
                if app.view.root.is_some() {
                    "All"
                } else {
                    "Branch"
                },
            ),
            ("Space", if app.paused { "Resume" } else { "Pause" }),
            ("Tab", "View"),
            ("←→", "History"),
            (", .", "Spikes"),
            ("b", "Baseline"),
            ("f", "Follow"),
            if app.compact {
                ("H", "Full")
            } else {
                ("h", "Cores")
            },
        ]
    };
    let mut x = 1;
    for (key, label) in keys {
        let needed = (key.width() + label.width() + 3) as u16;
        if x + needed > w.saturating_sub(14) {
            break;
        }
        x = s.put(x, y, w, key, bold(GREEN)) + 1;
        x = s.put(x, y, w, label, fg(FG)) + 2;
    }
    s.put(w - 14, y, 1, "?", bold(GREEN));
    s.put(w - 12, y, 4, "Help", fg(FG));
    s.put(w - 6, y, 1, "q", bold(GREEN));
    s.put(w - 4, y, 4, "Quit", fg(FG));
}

const HELP: &[(&str, &str)] = &[
    (
        "1 / 2 / 3",
        "Processes, process tree, activity  ·  Tab cycles",
    ),
    ("4 / 5", "Suspicious processes / logical CPU histories"),
    (", / .", "Jump to earlier / later CPU spike"),
    (
        "In Cores",
        "Enter goes to peak  ·  v shows processes at sample",
    ),
    (
        "Review · v",
        "See the flagged process alongside its parent and siblings",
    ),
    ("x / A", "Sort by risk / open alert history"),
    ("↑ ↓ / j k", "Select  ·  PgUp PgDn page  ·  Home End jump"),
    (
        "Enter",
        "Inspect process  ·  [ ] scroll details  ·  Esc close",
    ),
    ("T", "Inspect the selected process's threads / return"),
    ("f / u", "Follow by PID + creation time / jump to parent"),
    ("t / z / e", "Tree / fold branch / activity"),
    ("s", "Show only this process and descendants / clear"),
    (
        "Listed",
        "Totals of listed rows · RSS can count shared pages twice",
    ),
    ("v", "Jump from event to its snapshot  ·  Esc returns"),
    (
        "l / ΔCPU",
        "Order by CPU change in percentage points · rise>30pp",
    ),
    ("c m d i", "Order by CPU, RSS, RSS change or combined I/O"),
    ("p n a r", "PID, name, age or reverse  ·  click a column"),
    ("b", "Set or clear the RSS comparison baseline"),
    ("h / H", "Toggle core histories / compact dashboard"),
    ("Space", "Pause sampling or resume  ·  + faster  − slower"),
    ("← →", "Pause and step through snapshots, → at end samples"),
    ("rewind", "Time from oldest to newest snapshot in memory"),
    ("row cap", "--history-rows limits rewind on busy machines"),
    ("/", "Filter live  ·  Enter apply  ·  Esc cancel or clear"),
    ("Ctrl+U", "Clear the filter while editing"),
    ("w", "Watch the applied process filter / clear watch"),
    ("*", "Watch matches now · WATCH logs new matches"),
    ("FILTERS", "Space means AND  ·  | means OR  ·  ! negates"),
    ("Examples", "cpu>20 mem>=128M !chrome  |  state:z"),
    ("", "pid:42  ·  ppid:12  ·  age<2m  ·  name:\"my app\""),
    ("", "threads>8  ·  io>1M  ·  growth>4M  ·  event:gone"),
    (
        "",
        "suspicious  ·  !suspicious  ·  risk>=40  ·  rule:temp-image",
    ),
    (
        "REVIEW",
        "Scores prioritize review  ·  Enter explains matches",
    ),
    ("UNITS", "100% = one CPU  ·  K/M/G = KiB/MiB/GiB"),
    ("", "· = zero  ·  — = unavailable or awaiting a sample"),
    (
        "READ~ WRITE~",
        "Some processes have no readable I/O counters",
    ),
    (
        "ACTIVITY",
        "SEEN / GONE = appeared / disappeared between scans",
    ),
    ("", "CPU crosses 80%  ·  I/O crosses 10 MiB/s"),
    ("", "GROW = RSS increased by 16 MiB or more in a scan"),
    ("q / Ctrl+C", "Quit RustyMon"),
];

fn help(s: &mut Screen, app: &mut App, area: Rect) {
    use ratatui::widgets::Widget;
    let w = (area.width - 2).min(76);
    let h = (area.height - 2).min(HELP.len() as u16 + 3);
    let x = (area.width - w) / 2;
    let y = (area.height - h) / 2;
    let rect = Rect::new(x, y, w, h);
    Clear.render(rect, s.0);
    s.0.set_style(rect, fg(FG).bg(PANEL));
    s.strip(x, y, w, HEADER);
    s.put(x + 1, y, w - 2, "RustyMon   /   Controls", bold(GREEN));
    s.right(x + 1, y, w - 2, "Esc close", fg(FG));
    let count = usize::from(h - 3);
    app.help_scroll = app.help_scroll.min(HELP.len().saturating_sub(count));
    for (i, (key, desc)) in HELP.iter().skip(app.help_scroll).take(count).enumerate() {
        let row = y + 2 + i as u16;
        s.put(x + 1, row, 12, key, bold(BLUE));
        s.put(x + 14, row, w - 15, desc, fg(FG));
    }
    s.put(
        x + 1,
        y + h - 1,
        w - 2,
        format_compact!(
            "↑↓ scroll   {}–{} / {}",
            app.help_scroll + 1,
            app.help_scroll + count,
            HELP.len()
        ),
        fg(DIM),
    );
}

/// Bars are scaled consistently for CPU and relative to the local peak for RSS.
fn sparkline(values: impl Iterator<Item = Option<f64>>, min_scale: f64) -> CompactString {
    let data: Vec<_> = values.collect();
    let peak = data
        .iter()
        .flatten()
        .fold(min_scale, |max, &v| max.max(v))
        .max(1.0);
    let chars = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    data.into_iter()
        .map(|value| match value {
            Some(v) if v > 0.0 => chars[((v / peak * 7.0).round() as usize).min(7)],
            Some(_) => '·',
            None => ' ',
        })
        .collect()
}

fn process_graph(app: &App, key: Key, width: u16, memory: bool) -> CompactString {
    let start = (app.position + 1).saturating_sub(width as usize);
    sparkline(
        app.history.range(start..=app.position).map(|frame| {
            frame.metrics(key).and_then(|(cpu, rss)| {
                if memory {
                    Some(rss as f64)
                } else {
                    cpu.map(f64::from)
                }
            })
        }),
        if memory { 0.0 } else { 100.0 },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cli::Args,
        model::{Event, fixture},
        view::View,
    };
    use clap::Parser;
    use ratatui::{Terminal, backend::TestBackend};
    use std::sync::Arc;

    fn app() -> App {
        let mut f = fixture(&[(1, 0), (2, 1), (3, 2), (4, 0)]);
        f.processes[2].name = "工人 例子 — a long process".into();
        f.events
            .push(Event::new(EventKind::Cpu, f.processes[2].clone()));
        App::new(
            &Args::parse_from(["rustymon"]),
            View::default(),
            Arc::new(f),
            Default::default(),
        )
    }

    fn screen(app: &mut App, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|frame| {
            draw(frame.buffer_mut(), app);
        })
        .unwrap();
        let buffer = term.backend().buffer();
        let mut result = String::new();
        for y in 0..h {
            for x in 0..w {
                result.push_str(buffer[(x, y)].symbol());
            }
            result.push('\n');
        }
        result
    }

    #[test]
    fn all_views_report_the_retained_span_and_row_pressure() {
        let args = Args::parse_from([
            "rustymon",
            "--history-rows",
            "10",
            "--replay",
            "demo",
            "-i",
            "50",
        ]);
        let mut f = fixture(&[(1, 0)]);
        let mut a = App::new(
            &args,
            View::default(),
            Arc::new(f.clone()),
            Default::default(),
        );
        assert!(!screen(&mut a, 80, 24).contains("row cap"));
        for _ in 0..2 {
            f.timestamp_ms += 1500;
            a.push(Arc::new(f.clone()));
        }
        for tab in Tab::ALL {
            a.switch(tab);
            let text = screen(&mut a, 80, 24);
            assert!(text.contains("rewind 1.5s  row cap"), "{tab:?} {text}");
        }
    }

    #[test]
    fn partial_io_and_filtered_totals_are_labeled() {
        let mut a = app();
        let text = screen(&mut a, 80, 24);
        assert!(text.contains("READ~") && text.contains("WRITE~"));
        assert!(!text.contains("Listed"));
        a.view.filter = crate::filter::Filter::parse("pid<=2").unwrap();
        a.rebuild();
        let text = screen(&mut a, 80, 24);
        assert!(text.contains("CPU 3.0%   RSS 3.0M   2 threads"));
    }

    #[test]
    fn main_table_keeps_core_metrics_on_a_narrow_terminal() {
        let mut a = app();
        for width in [32, 40, 48, 60, 80, 112, 144, 200] {
            let text = screen(&mut a, width, 24);
            for col in ["PID", "PROCESS", "CPU%", "RSS"] {
                assert!(text.contains(col), "width {width}, missing {col}: {text}");
            }
        }
        a.switch(Tab::Activity);
        assert!(screen(&mut a, 80, 16).contains("EVENT"));
    }

    #[test]
    fn long_chart_keeps_an_old_spike_clickable_and_the_current_reading_separate() {
        let args = Args::parse_from(["rustymon", "--cores", "--history", "600"]);
        let mut frame = fixture(&[(1, 0)]);
        let start = frame.timestamp_ms;
        let mut app = App::new(
            &args,
            View::default(),
            Arc::new(frame.clone()),
            Default::default(),
        );
        for i in 1..600 {
            frame.timestamp_ms = start + i * 500;
            frame.host.spikes.clear();
            frame.host.cores[2] = Some(match i {
                238 => {
                    frame.host.spikes.push(crate::model::CoreSpike {
                        core: 2,
                        previous_percent: 42.0,
                        cpu_percent: 95.0,
                    });
                    95.0
                }
                239 | 598 => 99.0,
                _ => 42.0,
            });
            app.push(Arc::new(frame.clone()));
        }
        app.focus_core(2);
        for width in [48, 80, 110, 146, 230] {
            app.jump_to(599);
            app.notice = Some("latest sample".into());
            let mut buffer = Buffer::empty(Rect::new(0, 0, width, 30));
            let hits = draw(&mut buffer, &mut app);
            let (rect, _) = *hits.times.iter().find(|(_, index)| *index == 238).unwrap();
            if *NO_COLOR {
                assert!((rect.y..rect.bottom()).any(|y| buffer[(rect.x, y)].symbol() == "▲"));
            } else {
                assert_eq!(buffer[(rect.x, rect.bottom() - 1)].fg, CORAL);
            }
            assert_eq!(hits.times.last().unwrap().1, 599);
            assert!(hits.times.windows(2).all(|v| v[0].1 < v[1].1));
            hits.click(
                &mut app,
                MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: rect.x,
                    row: rect.y,
                    modifiers: crossterm::event::KeyModifiers::NONE,
                },
            );
            assert_eq!(app.position, 238);
            assert!(app.paused && app.notice.is_none());
            assert_eq!(app.current().timestamp_ms, start + 238 * 500);
            assert!(app.current().host.spiked(2));
        }
    }

    #[test]
    fn real_demo_renders_new_tabs_and_clicks_map_to_core_and_sample() {
        let input = include_str!("../../examples/demo.jsonl");
        let mut frames = input
            .lines()
            .map(|line| Arc::new(serde_json::from_str::<crate::model::Frame>(line).unwrap()));
        let mut app = App::new(
            &Args::parse_from(["rustymon"]),
            View::default(),
            frames.next().unwrap(),
            Default::default(),
        );
        for f in frames {
            app.push(f);
        }
        let mut buffer = Buffer::empty(Rect::new(0, 0, 136, 32));
        let hits = draw(&mut buffer, &mut app);
        assert_eq!(hits.cpus.len(), 8);
        let click = |row: u16, column: u16| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        let (cell, id) = hits.cpus[3];
        hits.click(&mut app, click(cell.y, cell.x));
        assert_eq!(app.core_id(), Some(id));
        let mut buffer = Buffer::empty(Rect::new(0, 0, 136, 32));
        let hits = draw(&mut buffer, &mut app);
        let (chart, index) = hits.times[1];
        assert_eq!(index, 1);
        hits.click(&mut app, click(chart.y, chart.x));
        assert_eq!(app.position, index);
        assert!(app.paused);
        app.jump_to(app.history.len() - 1);
        let text = screen(&mut app, 136, 32);
        for label in ["RECENT SPIKES", "BUSIEST PROCESSES", "PEAK%", "▲"] {
            assert!(text.contains(label), "{label}");
        }
        app.switch(Tab::Review);
        let text = screen(&mut app, 136, 28);
        for label in [
            "sync-helper",
            "deleted-image",
            "shm-image",
            "90 POINTS",
            "RECENT ALERTS",
        ] {
            assert!(text.contains(label), "{label}");
        }
        let mut buffer = Buffer::empty(Rect::new(0, 0, 136, 32));
        let hits = draw(&mut buffer, &mut app);
        let (rect, _) = hits.alerts[0];
        hits.click(&mut app, click(rect.y, rect.x));
        assert_eq!(app.tab, Tab::Activity);
        assert!(app.inspect);
        assert_eq!(
            app.selected_event().unwrap().event.trigger().unwrap().rule,
            "deleted-image"
        );
    }

    #[test]
    fn busy_replay_views_resize_and_scroll_at_layout_boundaries() {
        let f: crate::model::Frame = serde_json::from_str(
            include_str!("../../examples/demo.jsonl")
                .lines()
                .last()
                .unwrap(),
        )
        .unwrap();
        let mut app = App::new(
            &Args::parse_from(["rustymon"]),
            View::default(),
            Arc::new(f),
            Default::default(),
        );
        for tab in Tab::ALL {
            app.switch(tab);
            app.select(usize::MAX);
            for (w, h) in [
                (32, 7),
                (42, 9),
                (52, 13),
                (54, 15),
                (56, 17),
                (65, 18),
                (72, 20),
                (80, 24),
                (90, 17),
                (94, 22),
                (95, 23),
                (99, 25),
                (100, 22),
                (114, 18),
                (121, 26),
                (122, 21),
                (140, 34),
                (215, 52),
            ] {
                screen(&mut app, w, h);
                assert!(app.selected >= app.offset && app.selected < app.offset + app.visible);
                if tab != Tab::Cores {
                    app.toggle_inspector();
                    screen(&mut app, w, h);
                    app.toggle_inspector();
                }
            }
        }
    }

    #[test]
    fn compact_dashboard_can_restore_charts_without_losing_data() {
        let mut a = app();
        let full = screen(&mut a, 148, 32);
        assert!(full.contains("LOGICAL CPUs") && full.contains("HISTORY"));
        let n = a.visible;
        a.key(crossterm::event::KeyCode::Char('H').into());
        let small = screen(&mut a, 148, 32);
        assert!(!small.contains("LOGICAL CPUs") && !small.contains("HISTORY"));
        assert!(small.contains("READ~") && small.contains("CPU%") && a.visible > n);
        a.key(crossterm::event::KeyCode::Char('h').into());
        assert_eq!(screen(&mut a, 148, 32), full);
    }

    #[test]
    fn modes_render_after_resize_and_degenerate_dimensions() {
        let mut a = app();
        a.show_cores = true;
        for &(w, h) in &[
            (1, 1),
            (31, 6),
            (32, 7),
            (33, 12),
            (46, 9),
            (52, 11),
            (65, 12),
            (72, 13),
            (80, 24),
            (122, 21),
            (160, 44),
        ] {
            for tab in Tab::ALL {
                a.switch(tab);
                a.toggle_inspector();
                a.detail_scroll = usize::MAX;
                screen(&mut a, w, h);
                a.help = true;
                a.help_scroll = usize::MAX;
                screen(&mut a, w, h);
                a.help = false;
            }
        }
    }
}
