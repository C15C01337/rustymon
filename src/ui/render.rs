//! Draw only visible rows into Ratatui's diffed buffer. The hit map is produced
//! from the same geometry as the displayed cells, including after a resize.
mod dashboard;
mod inspector;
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
    format::{age, bytes, delta, percent, rate, utc},
    model::{EventKind, Key, Process, clean},
    view::Sort,
};

pub(super) const BASE: Color = Color::Rgb(14, 21, 31);
pub(super) const PANEL: Color = Color::Rgb(23, 34, 47);
pub(super) const HEADER: Color = Color::Rgb(32, 47, 63);
pub(super) const FOCUS: Color = Color::Rgb(31, 70, 81);
pub(super) const FG: Color = Color::Rgb(221, 233, 243);
pub(super) const DIM: Color = Color::Rgb(145, 165, 185);
pub(super) const MUTE: Color = Color::Rgb(86, 110, 132);
pub(super) const GREEN: Color = Color::Rgb(90, 226, 189);
pub(super) const BLUE: Color = Color::Rgb(114, 188, 255);
pub(super) const AMBER: Color = Color::Rgb(255, 197, 105);
pub(super) const CORAL: Color = Color::Rgb(255, 138, 117);
pub(super) const VIOLET: Color = Color::Rgb(196, 165, 255);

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

struct Screen<'a>(&'a mut Buffer);

impl Screen<'_> {
    fn put(&mut self, x: u16, y: u16, width: u16, text: impl AsRef<str>, style: Style) -> u16 {
        if y >= self.0.area.bottom() || x >= self.0.area.right() || width == 0 {
            return x;
        }
        self.0.set_stringn(x, y, text, width as usize, style).0
    }

    fn right(&mut self, x: u16, y: u16, width: u16, text: impl AsRef<str>, style: Style) {
        let len = text.as_ref().width().min(width as usize) as u16;
        self.put(x + width - len, y, len, text, style);
    }

    fn strip(&mut self, x: u16, y: u16, width: u16, bg: Color) {
        self.0
            .set_style(Rect::new(x, y, width, 1), Style::new().bg(bg));
    }
}

#[derive(Default)]
pub struct HitMap {
    tabs: Vec<(Rect, Tab)>,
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
            if let Some((_, tab)) = self.tabs.iter().find(|(r, _)| r.contains(point)) {
                app.switch(*tab);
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
        table::draw(&mut screen, app, header, &mut hit);
        footer(&mut screen, app, w, h - 1);
        if app.help {
            help(&mut screen, app, area);
        }
    }
    if *NO_COLOR {
        for cell in &mut screen.0.content {
            if cell.bg == FOCUS || cell.bg == HEADER || cell.bg == GREEN {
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
            ("b", "Baseline"),
            ("f", "Follow"),
            ("h", "Cores"),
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
    ("c m d i", "Order by CPU, RSS, RSS change or combined I/O"),
    ("p n a r", "PID, name, age or reverse  ·  click a column"),
    ("b", "Set or clear the RSS comparison baseline"),
    ("h", "Toggle logical CPU meters"),
    ("Space", "Pause sampling or resume  ·  + faster  − slower"),
    ("← →", "Pause and step through snapshots, → at end samples"),
    ("/", "Filter live  ·  Enter apply  ·  Esc cancel or clear"),
    ("Ctrl+U", "Clear the filter while editing"),
    ("w", "Watch the applied process filter / clear watch"),
    ("*", "Watch matches now · WATCH logs new matches"),
    ("FILTERS", "Space means AND  ·  | means OR  ·  ! negates"),
    ("Examples", "cpu>20 mem>=128M !chrome  |  state:z"),
    ("", "pid:42  ·  ppid:12  ·  age<2m  ·  name:\"my app\""),
    ("", "threads>8  ·  io>1M  ·  growth>4M  ·  event:gone"),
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
        f.events.push(Event {
            kind: EventKind::Cpu,
            process: f.processes[2].clone(),
        });
        App::new(
            &Args::parse_from(["rustymon"]),
            View::default(),
            Arc::new(f),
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
            for tab in [Tab::Processes, Tab::Tree, Tab::Activity] {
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
