use super::*;
use ratatui::{
    text::{Line, Span},
    widgets::{Paragraph, Widget, Wrap},
};

pub(super) fn draw(s: &mut Screen, app: &mut App, area: Rect, side: bool) {
    if area.height < 2 || area.width < 10 {
        return;
    }
    let mut panel = area;
    if side {
        for y in area.top()..area.bottom() {
            s.put(area.x, y, 1, "│", fg(MUTE));
        }
        panel.x += 1;
        panel.width -= 1;
    }
    s.0.set_style(panel, fg(FG).bg(PANEL));
    s.strip(panel.x, panel.y, panel.width, HEADER);
    let p = app.process().unwrap();
    let title = format_compact!("{}   PID {}", p.name, p.pid);
    s.put(panel.x + 1, panel.y, panel.width - 11, title, bold(GREEN));
    s.right(
        panel.x + 1,
        panel.y,
        panel.width - 2,
        if app.in_context() {
            "Esc back"
        } else {
            "Esc close"
        },
        fg(DIM),
    );

    let inner = Rect::new(panel.x + 1, panel.y + 1, panel.width - 2, panel.height - 1);
    let lines = if app.thread_view {
        threads(app, p, inner.width)
    } else {
        content(app, p, side, inner.width)
    };
    let paragraph = Paragraph::new(lines).wrap(Wrap { trim: false });
    let scroll = if app.detail_scroll == 0 {
        0
    } else {
        app.detail_scroll.min(
            paragraph
                .line_count(inner.width)
                .saturating_sub(inner.height as usize),
        )
    };
    paragraph.scroll((scroll as u16, 0)).render(inner, s.0);
    app.detail_scroll = scroll;
}

fn metric(label: &'static str, value: impl ToString, color: Color) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:<10}"), fg(DIM)),
        Span::styled(value.to_string(), fg(color)),
    ])
}

fn content(app: &App, p: &Process, side: bool, width: u16) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let cpu = format!(
        "{}%   {} pp   {} time",
        percent(p.cpu_percent),
        points(p.cpu_delta),
        age(p.cpu_time_us / 1_000_000)
    );
    let io = p.io_bytes_per_sec;
    let bandwidth = format!(
        "{} read/s   {} write/s",
        rate(io.map(|i| i.read)),
        rate(io.map(|i| i.write))
    );
    let growth = app
        .rows
        .get(app.selected)
        .map_or(p.rss_delta, |row| row.growth);
    let base = if app.baseline.is_some() && app.tab != Tab::Activity {
        " vs base"
    } else {
        ""
    };
    let memory = format!(
        "{}  ({}{})   {} virtual",
        bytes(p.rss_bytes),
        delta(growth),
        base,
        bytes(p.virtual_bytes)
    );
    let parent = if app.tab != Tab::Activity {
        app.current()
            .parent(p)
            .map(|parent| format!("{}  {}", parent.pid, parent.name))
    } else {
        None
    }
    .unwrap_or_else(|| p.ppid.to_string());
    if let Some(entry) = app.selected_event() {
        lines.push(metric(
            "Event",
            format!(
                "{} at {} UTC",
                entry.event.kind.label(),
                utc(entry.timestamp)
            ),
            AMBER,
        ));
    }
    if let Some(a) = &p.assessment {
        lines.push(Line::styled(
            format!("RISK  {} / 100", a.score),
            bold(risk_color(a.score)),
        ));
        for f in &a.findings {
            let tag = if app
                .selected_event()
                .is_some_and(|e| e.event.new_rules.contains(&f.rule))
            {
                "  NEW"
            } else {
                ""
            };
            lines.push(Line::styled(
                format!("+{}  {}{tag}", f.score, f.rule),
                bold(risk_color(f.score)),
            ));
            lines.push(Line::styled(f.reason.to_string(), fg(FG)));
        }
        lines.push(Line::default());
    }
    if side {
        lines.push(metric(
            "State",
            format!("{}   ·   {} old", p.state.label(), age(p.age_secs)),
            FG,
        ));
        lines.push(metric("Parent", parent, FG));
        lines.push(metric(
            "Threads",
            format!("{}   ·   priority {}", p.threads, p.priority),
            FG,
        ));
        lines.push(metric("Session", p.session, FG));
        if let Some(count) = p.handles {
            lines.push(metric("Handles", count, FG));
        }
        lines.push(Line::default());
        lines.push(metric("CPU", cpu, heat(p.cpu_percent)));
        if app.tab != Tab::Activity {
            lines.push(Line::styled(
                process_graph(app, p.key(), width, false).to_string(),
                fg(GREEN),
            ));
        }
        lines.push(metric("RSS", memory, BLUE));
        if app.tab != Tab::Activity {
            lines.push(Line::styled(
                process_graph(app, p.key(), width, true).to_string(),
                fg(BLUE),
            ));
        }
        lines.push(metric("I/O", bandwidth, VIOLET));
    } else {
        lines.push(Line::styled(
            format!(
                "{}   ·   {} threads   ·   age {}   ·   parent {}",
                p.state.label(),
                p.threads,
                age(p.age_secs),
                parent
            ),
            fg(FG),
        ));
        lines.push(metric("CPU", cpu, heat(p.cpu_percent)));
        lines.push(metric("RSS", memory, BLUE));
        lines.push(metric("I/O", bandwidth, VIOLET));
    }

    if app.details_key().is_some() {
        match &app.details {
            Some((key, Ok(info))) if *key == p.key() => {
                let files = info
                    .open_files
                    .map(|n| format!("   ·   {n} open fds"))
                    .unwrap_or_default();
                lines.push(metric(
                    "Owner",
                    format!("{}{files}", clean(info.owner.as_deref().unwrap_or("—"))),
                    FG,
                ));
                lines.push(metric(
                    "Image",
                    clean(info.executable.as_deref().unwrap_or("—")),
                    FG,
                ));
                lines.push(metric(
                    "Command",
                    clean(info.command.as_deref().unwrap_or("—")),
                    FG,
                ));
            }
            Some((key, Err(err))) if *key == p.key() => lines.push(metric("Details", err, AMBER)),
            _ => lines.push(Line::styled("Reading process details…", fg(DIM))),
        }
    } else {
        lines.push(Line::styled(
            "Historical view · live metadata hidden",
            fg(DIM),
        ));
    }
    if let Some(total) = p.io_bytes {
        lines.push(metric(
            "I/O total",
            format!(
                "{} read   {} written",
                bytes(total.read),
                bytes(total.write)
            ),
            FG,
        ));
    }
    if !side {
        let handles = p
            .handles
            .map(|n| format!("   ·   {n} handles"))
            .unwrap_or_default();
        lines.push(metric(
            "Session",
            format!("{}   ·   priority {}{handles}", p.session, p.priority),
            FG,
        ));
        if app.tab != Tab::Activity {
            lines.push(metric(
                "CPU trend",
                process_graph(app, p.key(), width.saturating_sub(10), false),
                GREEN,
            ));
            lines.push(metric(
                "RSS trend",
                process_graph(app, p.key(), width.saturating_sub(10), true),
                BLUE,
            ));
        }
    }
    if app.tab != Tab::Activity {
        let start = app.position + 1;
        let (mut peak_cpu, mut peak_mem) = (0.0_f32, 0_u64);
        let mut observed = 0;
        for f in app.history.iter().take(start) {
            if let Some((cpu, rss)) = f.metrics(p.key()) {
                observed += 1;
                peak_mem = peak_mem.max(rss);
                peak_cpu = peak_cpu.max(cpu.unwrap_or(0.0));
            }
        }
        lines.push(metric(
            "Peaks",
            format!(
                "{peak_cpu:.1}%   {} RSS   ({observed} samples)",
                bytes(peak_mem)
            ),
            FG,
        ));
    }
    lines
}

fn threads(app: &App, p: &Process, width: u16) -> Vec<Line<'static>> {
    let mut lines = vec![Line::styled(
        format!("{} threads   ·   T overview", p.threads),
        fg(DIM),
    )];
    let Some(group) = app
        .current()
        .thread_sample
        .as_ref()
        .filter(|g| g.belongs_to(p))
    else {
        let message = if app.replay || app.paused {
            "No thread data in this snapshot"
        } else {
            "Waiting for the next thread sample…"
        };
        lines.push(Line::styled(message, fg(AMBER)));
        return lines;
    };
    if group.entries.is_empty() {
        lines.push(Line::styled("No readable threads", fg(DIM)));
        return lines;
    }
    lines.push(Line::styled(
        "    TID S  PRI   CPU%    TIME  THREAD",
        bold(BLUE),
    ));
    for t in group.ranked() {
        let label: String = t
            .name
            .chars()
            .take(width.saturating_sub(32) as usize)
            .collect();
        let head = format!("{:>7} {} {:>4} ", t.tid, t.state.code(), t.priority);
        let body = format!("{:>6}", percent(t.cpu_percent));
        let tail = format!(" {:>7}  {}", age(t.cpu_time_us / 1_000_000), label);
        lines.push(Line::from(vec![
            Span::styled(head, fg(FG)),
            Span::styled(body, fg(heat(t.cpu_percent))),
            Span::styled(tail, fg(DIM)),
        ]));
    }
    lines
}
