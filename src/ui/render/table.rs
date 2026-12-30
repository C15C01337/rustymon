use super::*;
use crate::view::Row;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Column {
    Time,
    Kind,
    Field(Sort),
    Trend,
}

impl Column {
    fn width(self) -> u16 {
        match self {
            Self::Time => 8,
            Self::Kind => 6,
            Self::Field(Sort::Name) => 7,
            Self::Field(Sort::State) => 1,
            Self::Field(Sort::Threads) => 4,
            Self::Field(Sort::Cpu | Sort::Risk) => 5,
            Self::Trend => 10,
            Self::Field(_) => 7,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Time => "UTC",
            Self::Kind => "EVENT",
            Self::Field(sort) => sort.label(),
            Self::Trend => "HISTORY",
        }
    }

    fn align_left(self) -> bool {
        matches!(
            self,
            Self::Time | Self::Kind | Self::Field(Sort::Name) | Self::Trend
        )
    }
}

struct Slot {
    column: Column,
    x: u16,
    width: u16,
}

fn columns(w: u16, app: &App) -> Vec<Slot> {
    use Column::*;
    use Sort::*;
    let events = app.tab == Tab::Activity;
    let mut selected = Vec::new();
    let mut space = w - 2;
    // Always prioritize the identifiers and current sort metric over optional columns.
    let mut include = |column: Column, spare: u16| {
        let size = column.width() + 1;
        if !selected.contains(&column) && space >= size + spare {
            selected.push(column);
            space -= size;
        }
    };
    if events {
        include(Kind, 0);
    }
    include(Field(Pid), 0);
    include(Field(Name), 0);
    if !events {
        include(Field(app.view.sort), 0);
    }
    if events {
        include(Time, 0);
    }
    include(Field(Cpu), 0);
    include(Field(Mem), 0);
    include(Field(State), 6);
    if app.current().host.detection.is_some() || events {
        include(Field(Risk), 6);
    }
    include(Field(Growth), 8);
    if app.current().host.io_enabled && (events || app.view.sort != Io) {
        include(Field(Read), 8);
        include(Field(Write), 8);
    }
    include(Field(Threads), 8);
    include(Field(Age), 8);
    if !events && !app.compact {
        include(Trend, 9);
    }
    include(Field(Ppid), 12);
    include(Field(Rise), 24);

    // Preserve a useful name width, then spend spare columns on state labels,
    // CPU history and a little separation between numeric groups.
    let padding = if space >= 36 { 1 } else { 0 };
    let spaced = |column| matches!(column, Field(Cpu | Mem | Read | Threads | Age | Risk | Pid));
    let reserved = padding * selected.iter().filter(|&&col| spaced(col)).count() as u16;
    space -= reserved;
    let state_extra = if space >= 21 && selected.contains(&Field(State)) {
        8
    } else {
        0
    };
    space -= state_extra;
    let trend_extra = if selected.contains(&Trend) {
        space.saturating_sub(13).min(16)
    } else {
        0
    };
    space -= trend_extra;
    let mut result = Vec::with_capacity(selected.len());
    let mut x = 2;
    for column in [
        Time,
        Kind,
        Field(Pid),
        Field(Ppid),
        Field(Name),
        Field(State),
        Field(Risk),
        Field(Cpu),
        Field(Rise),
        Trend,
        Field(Mem),
        Field(Growth),
        Field(Io),
        Field(Read),
        Field(Write),
        Field(Threads),
        Field(Age),
    ] {
        if selected.contains(&column) {
            let width = column.width()
                + match column {
                    Field(Name) => space,
                    Field(State) => state_extra,
                    Trend => trend_extra,
                    _ => 0,
                };
            if spaced(column) {
                x += padding;
            }
            result.push(Slot { column, x, width });
            x += width + 1;
        }
    }
    result
}

pub(super) fn draw(s: &mut Screen, app: &App, header: Rect, hit: &mut HitMap) {
    let w = header.width;
    let slots = columns(w, app);
    s.strip(0, header.y, w, HEADER);
    for &Slot { column, x, width } in &slots {
        let active = app.tab != Tab::Activity && column == Column::Field(app.view.sort);
        let mut label = CompactString::new(if column == Column::Field(Sort::State) && width > 1 {
            "STATE"
        } else {
            column.label()
        });
        if let Column::Field(sort) = column
            && app.tab != Tab::Activity
        {
            hit.columns.push((Rect::new(x, header.y, width, 1), sort));
        }
        if active && label.width() < width as usize {
            label.push(if app.view.sort.descending(app.view.reverse) {
                '↓'
            } else {
                '↑'
            });
        }
        let style = if active { bold(GREEN) } else { bold(DIM) };
        if column.align_left() {
            s.put(x, header.y, width, &label, style);
        } else {
            s.right(x, header.y, width, &label, style);
        }
    }

    if app.len() == 0 {
        let text = if app.tab == Tab::Activity && app.log.is_empty() {
            "No changes yet · waiting for activity"
        } else if app
            .view
            .root
            .is_some_and(|key| app.current().lookup(key).is_none())
        {
            "Branch unavailable · s clears"
        } else {
            "No matches · / edit filter · Esc clear"
        };
        let x = w.saturating_sub(text.width() as u16) / 2;
        s.put(x, hit.body.y + hit.body.height / 2, w, text, fg(DIM));
        return;
    }

    for line in 0..hit.body.height {
        let index = app.offset + line as usize;
        if index >= app.len() {
            break;
        }
        let y = line + hit.body.y;
        let selected = index == app.selected;
        if selected {
            s.strip(0, y, w, FOCUS);
            s.put(
                0,
                y,
                1,
                if app.follow.is_some() { "◆" } else { "▌" },
                bold(GREEN),
            );
        }
        if !selected && index % 2 == 1 {
            s.strip(0, y, w, STRIPE);
        }
        let (p, row, event) = if app.tab == Tab::Activity {
            let entry = &app.log[app.events[index]];
            let p = &entry.event.process;
            (
                p,
                Row {
                    growth: p.rss_delta,
                    ..Row::default()
                },
                Some(entry),
            )
        } else {
            let row = app.rows[index];
            (&app.current().processes[row.index], row, None)
        };
        if app.tab != Tab::Activity && app.watch.as_ref().is_some_and(|w| w.matches(p)) {
            s.put(1, y, 1, "*", bold(AMBER));
        } else if p.risk() > 0 {
            s.cell(1, y, "!", bold(risk_color(p.risk())));
        }
        for &Slot { column, x, width } in &slots {
            let (text, style) = match column {
                Column::Time => (utc(event.unwrap().timestamp), fg(DIM)),
                Column::Kind => {
                    let kind = event.unwrap().event.kind;
                    let color = match kind {
                        EventKind::Seen => GREEN,
                        EventKind::Gone => DIM,
                        EventKind::Renamed => BLUE,
                        EventKind::Cpu | EventKind::Alert => CORAL,
                        EventKind::Growth => AMBER,
                        EventKind::Io => VIOLET,
                        EventKind::Watch => AMBER,
                    };
                    (CompactString::new(kind.label()), bold(color))
                }
                Column::Trend => (
                    process_graph(app, p.key(), width, false),
                    fg(if p.cpu_percent.unwrap_or(0.0) > 0.0 {
                        GREEN
                    } else {
                        MUTE
                    }),
                ),
                Column::Field(Sort::Name) => {
                    let indent = if app.tab == Tab::Tree {
                        let indent =
                            row.depth.min((width.saturating_sub(6) / 2) as usize) as u16 * 2;
                        let symbol = if row.folded {
                            "▸ "
                        } else if row.has_children {
                            "▾ "
                        } else if row.depth > 0 {
                            "└ "
                        } else {
                            "  "
                        };
                        s.put(
                            x + indent,
                            y,
                            2,
                            symbol,
                            fg(if row.has_children { BLUE } else { MUTE }),
                        );
                        indent + 2
                    } else {
                        0
                    };
                    let size = width.saturating_sub(indent);
                    let clipped = p.name.width() > size as usize;
                    s.put(
                        x + indent,
                        y,
                        size.saturating_sub(u16::from(clipped)),
                        &p.name,
                        if p.risk() > 0 {
                            bold(risk_color(p.risk()))
                        } else if selected {
                            bold(FG)
                        } else {
                            fg(FG)
                        },
                    );
                    if clipped {
                        s.put(x + width - 1, y, 1, "…", fg(DIM));
                    }
                    continue;
                }
                Column::Field(Sort::State) if width > 1 => {
                    let (_, style) = metric(p, row.growth, Sort::State);
                    (p.state.label().into(), style)
                }
                Column::Field(sort) => metric(p, row.growth, sort),
            };
            if column.align_left() {
                s.put(x, y, width, text, style);
            } else {
                s.right(x, y, width, text, style);
            }
        }
    }
    scrollbar(s, app, w, hit.body);
}

pub(super) fn scrollbar(s: &mut Screen, app: &App, w: u16, body: Rect) {
    if app.len() > app.visible {
        let height = body.height as usize;
        let thumb = (height * height / app.len()).max(1);
        let top = app.offset * (height.saturating_sub(thumb)) / (app.len() - app.visible);
        for i in 0..height {
            let active = (top..top + thumb).contains(&i);
            s.put(
                w - 1,
                body.y + i as u16,
                1,
                if active { "┃" } else { "│" },
                fg(if active { GREEN } else { MUTE }),
            );
        }
    }
}

fn metric(p: &Process, growth: Option<i64>, sort: Sort) -> (CompactString, Style) {
    use Sort::*;
    match sort {
        Pid => (format_compact!("{}", p.pid), fg(DIM)),
        Ppid => (format_compact!("{}", p.ppid), fg(DIM)),
        State => (
            p.state.code().into(),
            fg(match p.state {
                crate::model::State::Running => GREEN,
                crate::model::State::Zombie | crate::model::State::Dead => CORAL,
                crate::model::State::Blocked | crate::model::State::Stopped => AMBER,
                _ => DIM,
            }),
        ),
        Cpu => (percent(p.cpu_percent), fg(heat(p.cpu_percent))),
        Rise => (
            points(p.cpu_delta),
            fg(match p.cpu_delta {
                Some(d) if d >= 30.0 => CORAL,
                Some(d) if d >= 1.0 => AMBER,
                Some(d) if d <= -1.0 => GREEN,
                _ => MUTE,
            }),
        ),
        Risk => match p.risk() {
            0 => ("·".into(), fg(MUTE)),
            n => (format_compact!("{n}"), bold(risk_color(n))),
        },
        Mem => (
            bytes(p.rss_bytes),
            fg(if p.rss_bytes > 0 { BLUE } else { MUTE }),
        ),
        Growth => (
            delta(growth),
            fg(match growth {
                Some(d) if d > 0 => AMBER,
                Some(d) if d < 0 => GREEN,
                _ => MUTE,
            }),
        ),
        Read | Write | Io => {
            let amount = p.io_bytes_per_sec.map(|v| match sort {
                Read => v.read,
                Write => v.write,
                _ => v.total(),
            });
            (
                rate(amount),
                fg(if amount.unwrap_or(0) == 0 {
                    MUTE
                } else if sort == Write {
                    AMBER
                } else {
                    VIOLET
                }),
            )
        }
        Threads => (format_compact!("{}", p.threads), fg(DIM)),
        Age => (age(p.age_secs), fg(DIM)),
        Name => unreachable!("process name has its own tree layout"),
    }
}
