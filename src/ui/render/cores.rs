//! Logical CPU history and the process context at the selected time.
use super::*;

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[derive(Default)]
struct Stats {
    last: Option<f32>,
    delta: Option<f32>,
    avg: Option<f32>,
    peak: Option<f32>,
    spikes: usize,
}

fn stats(app: &App, id: u32) -> Stats {
    let mut result = Stats::default();
    let mut count = 0;
    let mut total = 0.0;
    for frame in app.history.range(..=app.position) {
        let host = frame.host();
        let value = host.load(id);
        result.delta = value.zip(result.last).map(|(n, p)| n - p);
        result.last = value;
        if let Some(n) = value {
            result.peak = Some(result.peak.unwrap_or(0.0).max(n));
            total += n;
            count += 1;
        }
        result.spikes += usize::from(host.spiked(id));
    }
    if count > 0 {
        result.avg = Some(total / count as f32);
    }
    result
}

pub(super) fn overview(s: &mut Screen, app: &App, area: Rect, hit: &mut HitMap) -> u16 {
    let (w, h) = (area.width, area.height);
    let Some(id) = app.core_id() else {
        s.put(1, 1, w - 2, "No logical CPU readings", fg(DIM));
        return 2;
    };
    let summary = stats(app, id);
    let graph_width = if w >= 108 && h >= 18 { w - 39 } else { w };
    let height = if h < 13 { 2 } else { (h / 3).clamp(5, 11) };
    let details = if height >= 5 {
        s.card(
            Rect::new(0, 1, graph_width, height),
            &format_compact!("CPU {id:02}   /   HISTORY"),
            GREEN,
        )
    } else {
        Rect::new(1, 1, w - 2, 2)
    };
    let x = details.x;
    let y = details.y;
    let label = if height < 5 {
        format_compact!("CPU {id}   {}%", percent(summary.last))
    } else {
        format_compact!("{}%", percent(summary.last))
    };
    let end = s.put(x, y, details.width, label, bold(heat(summary.last))) + 2;
    let remaining = details.right().saturating_sub(end);
    let info = if remaining >= 56 {
        format_compact!(
            "avg {}%   peak {}%   {} spike{}   ·   {} sample{}",
            percent(summary.avg),
            percent(summary.peak),
            summary.spikes,
            plural(summary.spikes),
            app.position + 1,
            plural(app.position + 1)
        )
    } else if remaining >= 28 {
        format_compact!(
            "peak {}%   {} spike{}",
            percent(summary.peak),
            summary.spikes,
            plural(summary.spikes)
        )
    } else {
        format_compact!("max {}%", percent(summary.peak))
    };
    s.right(end, y, remaining, info, fg(FG));
    let mut chart = Rect::new(x, y + 1, details.width, details.height - 1);
    if chart.height >= 4 {
        chart.height -= 1;
        s.put(
            x,
            chart.bottom(),
            8,
            utc(app.history[0].timestamp()),
            fg(DIM),
        );
        if chart.width >= 52 && app.position + 1 > usize::from(chart.width) {
            let label = "spike or peak per column";
            let len = label.len() as u16;
            s.put(
                x + (chart.width - len) / 2,
                chart.bottom(),
                len,
                label,
                fg(DIM),
            );
        }
        s.right(
            x,
            chart.bottom(),
            chart.width,
            format_compact!("{} UTC", utc(app.current().timestamp_ms)),
            fg(DIM),
        );
    }
    charts::load_chart(s, app, chart, Some(id), hit);
    if graph_width < w {
        let inner = s.card(
            Rect::new(graph_width, 1, w - graph_width, height),
            "RECENT SPIKES",
            CORAL,
        );
        let mut y = inner.y;
        'frames: for (i, frame) in app.history.iter().enumerate().take(app.position + 1).rev() {
            for spike in &frame.host().spikes {
                if y >= inner.bottom() {
                    break 'frames;
                }
                let style = if i == app.position {
                    bold(CORAL)
                } else {
                    fg(AMBER)
                };
                s.put(inner.x, y, 8, utc(frame.timestamp()), fg(DIM));
                s.put(
                    inner.x + 10,
                    y,
                    9,
                    format_compact!("CPU {:02}", spike.core),
                    style,
                );
                s.right(
                    inner.x + 19,
                    y,
                    inner.width - 19,
                    format_compact!(
                        "{:.0}→{:.0}%  +{:.0}",
                        spike.previous_percent,
                        spike.cpu_percent,
                        spike.rise()
                    ),
                    style,
                );
                hit.spikes
                    .push((Rect::new(inner.x, y, inner.width, 1), i, spike.core));
                y += 1;
            }
        }
        if y == inner.y {
            s.put(inner.x, y, inner.width, "No spikes in history", fg(DIM));
        }
    }
    let mut bottom = height + 1;
    if h >= 15 {
        let frame = app.current();
        let host = &frame.host;
        let spikes: usize = app
            .history
            .range(..=app.position)
            .map(|f| f.host().spikes.len())
            .sum();
        let end = s.put(
            1,
            bottom,
            w - 2,
            format_compact!(
                "{} logical CPU{}   ·   {}% total   ·   ▲ {spikes} spike{}",
                host.cores.len(),
                plural(host.cores.len()),
                percent(host.cpu_percent),
                plural(spikes)
            ),
            fg(FG),
        );
        let (right, style) = history_status(app, w.saturating_sub(end + 3));
        s.right(1, bottom, w - 2, right, style);
        bottom += 1;
    }
    bottom
}

pub(super) fn draw(s: &mut Screen, app: &mut App, header: Rect, hit: &mut HitMap) {
    let width = header.width;
    let large = width >= 68;
    let medium = width >= 49;
    let stats_width = if large {
        49
    } else if medium {
        33
    } else {
        22
    };
    let history_width = (width - stats_width - 2).min(180);
    s.strip(0, header.y, width, HEADER);
    for (x, txt) in [(2, "CPU"), (10, "NOW%"), (17, "PEAK%")] {
        s.put(x, header.y, 6, txt, bold(DIM));
    }
    if medium {
        s.put(25, header.y, 7, "AVG%", bold(DIM));
    }
    if large {
        s.put(33, header.y, 7, "Δ PP", bold(DIM));
        s.put(40, header.y, 7, "SPIKES", bold(DIM));
    }
    s.put(stats_width, header.y, history_width, "HISTORY", bold(DIM));
    let rows = hit.body.height.min(app.len().min(u16::MAX as usize) as u16);
    let graph_x = stats_width;
    for line in 0..rows {
        let i = app.offset + line as usize;
        let id = app.current().host.core_id(i);
        let data = stats(app, id);
        let y = hit.body.y + line;
        let selected = i == app.selected;
        if selected {
            s.strip(0, y, width, FOCUS);
            s.cell(0, y, "▌", bold(GREEN));
        } else if i % 2 == 1 {
            s.strip(0, y, width, STRIPE);
        }
        s.put(
            2,
            y,
            6,
            format_compact!("{id:02}"),
            if selected { bold(GREEN) } else { fg(FG) },
        );
        s.right(8, y, 6, percent(data.last), bold(heat(data.last)));
        s.right(16, y, 6, percent(data.peak), fg(heat(data.peak)));
        if medium {
            s.right(23, y, 6, percent(data.avg), fg(FG));
        }
        if large {
            let (delta, style) = match data.delta {
                Some(d) if d.abs() < 0.05 => ("·".into(), fg(MUTE)),
                Some(d) => (
                    format_compact!("{d:+.1}"),
                    fg(if d > 0.0 { AMBER } else { GREEN }),
                ),
                None => ("—".into(), fg(MUTE)),
            };
            s.right(30, y, 7, delta, style);
            s.right(
                39,
                y,
                7,
                data.spikes.to_string(),
                fg(if data.spikes > 0 { CORAL } else { DIM }),
            );
        }
        charts::core_strip(s, app, id, graph_x, y, history_width);
    }
    table::scrollbar(s, app, width, hit.body);
    let space = hit.body.height - rows;
    if space >= 5 {
        let area = Rect::new(0, hit.body.y + rows + 1, width, space - 1);
        busiest(s, app, area, hit);
    }
    hit.body.height = rows;
}

fn busiest(s: &mut Screen, app: &App, area: Rect, hit: &mut HitMap) {
    let frame = app.current();
    let title = format_compact!(
        "BUSIEST PROCESSES   /   {} UTC   /   ALL CPUs",
        utc(frame.timestamp_ms)
    );
    let inner = s.card(area, &title, BLUE);
    let mut tasks = frame
        .processes
        .iter()
        .filter(|p| p.cpu_percent.is_some_and(|v| v > 0.0))
        .collect::<Vec<_>>();
    let count = inner.height as usize;
    let order = |a: &&Process, b: &&Process| {
        b.cpu_percent
            .unwrap_or_default()
            .total_cmp(&a.cpu_percent.unwrap_or_default())
            .then(a.pid.cmp(&b.pid))
    };
    if tasks.len() > count {
        tasks.select_nth_unstable_by(count, order);
        tasks.truncate(count);
    }
    tasks.sort_unstable_by(order);
    let peak = tasks
        .first()
        .and_then(|p| p.cpu_percent)
        .unwrap_or_default()
        .max(100.0);
    if tasks.is_empty() {
        s.put(
            inner.x,
            inner.y,
            inner.width,
            "Waiting for CPU activity",
            fg(DIM),
        );
    }
    for (offset, p) in tasks.iter().enumerate() {
        let y = inner.y + offset as u16;
        let name_width = inner.width.saturating_sub(18).clamp(5, 24);
        s.right(inner.x, y, 7, p.pid.to_string(), fg(DIM));
        s.put(inner.x + 9, y, name_width, &p.name, fg(FG));
        s.right(
            inner.x + 10 + name_width,
            y,
            7,
            format_compact!("{}%", percent(p.cpu_percent)),
            fg(heat(p.cpu_percent)),
        );
        if inner.width >= 64 {
            let x = inner.x + name_width + 19;
            let d = p.cpu_delta.unwrap_or_default();
            s.right(
                x,
                y,
                10,
                format_compact!("{} pp", points(p.cpu_delta)),
                fg(if d >= 30.0 {
                    CORAL
                } else if d > 0.0 {
                    AMBER
                } else {
                    DIM
                }),
            );
            let x = x + 12;
            let w = (inner.right() - x) / 2;
            charts::meter(
                s,
                x,
                y,
                w - 1,
                f64::from(p.cpu_percent.unwrap_or_default() * 100.0 / peak),
                BLUE,
            );
            s.right(
                x + w + 1,
                y,
                w - 1,
                process_graph(app, p.key(), w - 1, false),
                fg(GREEN),
            );
        }
        hit.processes
            .push((Rect::new(inner.x, y, inner.width, 1), p.key()));
    }
}
