use super::*;
use crate::model::State;

pub(super) fn draw(s: &mut Screen, app: &App, area: Rect, hit: &mut HitMap) -> u16 {
    let (w, h) = (area.width, area.height);
    title(s, app, w, hit);
    if app.tab == Tab::Cores {
        return cores::overview(s, app, area, hit);
    }
    let mut y = 1;
    if app.tab == Tab::Review {
        y += review::summary(s, app, area);
    } else {
        if !app.compact && h >= 22 && w >= 94 && !(app.inspect && w < 122 && h < 27) {
            panels(s, app, w, hit);
            y += 6;
        } else if h >= 12 && w >= 72 {
            compact(s, app, w);
            y += 2;
        } else if h >= 9 {
            let host = &app.current().host;
            s.put(
                1,
                y,
                w - 2,
                format_compact!(
                    "CPU {}%   RAM {} / {}   {} processes",
                    percent(host.cpu_percent),
                    bytes(host.memory_used),
                    bytes(host.memory_total),
                    app.current().processes.len()
                ),
                fg(FG),
            );
            y += 1;
        }
        if !app.compact && app.show_cores && h >= 13 && !app.current().host.cores.is_empty() {
            let height = if app.inspect && w < 122 {
                2
            } else {
                (h / 6).clamp(1, 6)
            };
            y += core_grid(s, app, Rect::new(0, y, w, height), h >= 18 && w >= 56, hit);
        }
    }
    if h >= 9 || app.tab != Tab::Review {
        status(s, app, w, y);
        y += 1;
    }
    if app.tab.process_list()
        && w >= 56
        && h >= 12
        && !app.rows.is_empty()
        && (app.view.root.is_some() || !app.view.filter.is_empty())
    {
        totals(s, app, w, y);
        y += 1;
    }
    y
}

fn title(s: &mut Screen, app: &App, w: u16, hit: &mut HitMap) {
    let frame = app.current();
    s.strip(0, 0, w, PANEL);
    let logo = if w >= 88 {
        " ▂▅▇  RUSTYMON "
    } else if w >= 56 {
        " RUSTYMON "
    } else {
        " RM "
    };
    let mut x = s.put(0, 0, w, logo, bold(BASE).bg(GREEN)) + 1;
    let tabs = if w >= 88 {
        [
            " 1 Processes ",
            " 2 Tree ",
            " 3 Activity ",
            " 4 Review ",
            " 5 Cores ",
        ]
    } else if w >= 66 {
        [" 1 List ", " 2 Tree ", " 3 Log ", " 4 Review ", " 5 Cores "]
    } else if w >= 46 {
        [" List ", " Tree ", " Log ", " Risk ", " CPU "]
    } else {
        [" 1 ", " 2 ", " 3 ", " 4 ", " 5 "]
    };
    let flagged = frame.host.detection.as_ref().is_some_and(|d| d.flagged > 0);
    for (tab, label) in Tab::ALL.into_iter().zip(tabs) {
        let style = if tab == app.tab {
            bold(GREEN).bg(FOCUS)
        } else if tab == Tab::Review && flagged {
            fg(AMBER)
        } else {
            fg(DIM)
        };
        let end = s.put(x, 0, w, label, style);
        hit.tabs.push((Rect::new(x, 0, end - x, 1), tab));
        x = end;
    }
    let (mode, color) = if app.eof && app.at_latest() {
        ("END", AMBER)
    } else if app.paused {
        ("PAUSED", AMBER)
    } else if app.replay {
        ("REPLAY", VIOLET)
    } else if app.recording {
        ("REC", CORAL)
    } else {
        ("LIVE", GREEN)
    };
    let mut right = w - 1;
    if right.saturating_sub(x) >= 34 {
        right -= 12;
        s.put(
            right,
            0,
            12,
            format_compact!("{} UTC", utc(frame.timestamp_ms)),
            fg(DIM),
        );
        right -= 3;
    }
    if right.saturating_sub(x) >= 18 {
        let interval = format_compact!("{} ms", app.interval_ms);
        right -= interval.len() as u16;
        s.put(right, 0, 8, &interval, fg(FG));
        right -= 3;
    }
    let gap = right.saturating_sub(x);
    if gap >= 9 {
        s.right(x, 0, gap, format_compact!("● {mode}"), bold(color));
    } else {
        s.right(x, 0, gap, mode, bold(color));
    }
}

fn speed(value: Option<u64>, enabled: bool) -> CompactString {
    match value {
        Some(n) => format_compact!("{}/s", bytes(n)),
        None if enabled => "—".into(),
        None => "off".into(),
    }
}

fn panels(s: &mut Screen, app: &App, width: u16, hit: &mut HitMap) {
    let frame = app.current();
    let h = &frame.host;
    let saved = &app.history[app.position];
    let w = u32::from(width);
    let (a, b, c) = (
        (w * 29 / 100) as u16,
        (w * 54 / 100) as u16,
        (w * 79 / 100) as u16,
    );
    let cpu = s.card(Rect::new(0, 1, a, 6), "CPU", GREEN);
    let mem = s.card(Rect::new(a, 1, b - a, 6), "MEMORY", BLUE);
    let io = s.card(Rect::new(b, 1, c - b, 6), "PROCESS I/O", VIOLET);
    let info = s.card(Rect::new(c, 1, width - c, 6), "TASKS", FG);

    s.put(
        cpu.x,
        2,
        8,
        format_compact!("{}%", percent(h.cpu_percent)),
        bold(heat(h.cpu_percent)),
    );
    s.right(
        cpu.x + 8,
        2,
        cpu.width - 8,
        format_compact!("{} logical", h.cores.len()),
        fg(DIM),
    );
    charts::load_chart(s, app, Rect::new(cpu.x, 3, cpu.width, 3), None, hit);

    let used = 100.0 * h.memory_used as f64 / h.memory_total.max(1) as f64;
    s.put(
        mem.x,
        2,
        mem.width - 6,
        format_compact!("{} / {}", bytes(h.memory_used), bytes(h.memory_total)),
        bold(FG),
    );
    s.right(
        mem.x,
        2,
        mem.width,
        format_compact!("{used:.1}%"),
        bold(BLUE),
    );
    charts::meter(s, mem.x, 3, mem.width, used, BLUE);
    s.put(mem.x, 4, mem.width - 7, "Available", fg(DIM));
    s.right(
        mem.x,
        4,
        mem.width,
        bytes(h.memory_total.saturating_sub(h.memory_used)),
        fg(FG),
    );
    s.put(mem.x, 5, mem.width - 8, "Uptime", fg(DIM));
    s.right(mem.x, 5, mem.width, age(h.uptime_secs), fg(FG));

    for (write, y, label, paint) in [
        (
            false,
            2,
            if saved.partial { "READ~" } else { "READ" },
            VIOLET,
        ),
        (
            true,
            4,
            if saved.partial { "WRITE~" } else { "WRITE" },
            AMBER,
        ),
    ] {
        let get = |v: crate::model::Io| if write { v.write } else { v.read };
        let value = speed(saved.io.map(get), h.io_enabled);
        s.put(io.x, y, 6, label, fg(paint));
        s.right(io.x, y, io.width, value, bold(FG));
        let first = (app.position + 1).saturating_sub(io.width as usize);
        let chart = sparkline(
            app.history
                .range(first..=app.position)
                .map(|f| f.io.map(|v| get(v) as f64)),
            1.0,
        );
        s.fill(io.x, y + 1, io.width, "·", fg(BORDER));
        s.right(io.x, y + 1, io.width, chart, fg(paint));
    }

    let mut threads = 0_u64;
    let mut running = 0;
    for p in &frame.processes {
        threads += u64::from(p.threads);
        running += usize::from(p.state == State::Running);
    }
    let (flagged, color) = match &h.detection {
        Some(d) if d.flagged > 0 => (format_compact!("{}", d.flagged), AMBER),
        Some(_) => ("0".into(), GREEN),
        None => ("—".into(), DIM),
    };
    for (y, label, value, style) in [
        (
            2,
            "Processes",
            format_compact!("{}", frame.processes.len()),
            bold(FG),
        ),
        (3, "Threads", format_compact!("{threads}"), fg(FG)),
        (4, "Running", format_compact!("{running}"), fg(GREEN)),
        (5, "For review", flagged, bold(color)),
    ] {
        s.put(
            info.x,
            y,
            info.width.saturating_sub(4),
            label,
            if y == 5 { fg(color) } else { fg(DIM) },
        );
        s.right(info.x, y, info.width, value, style);
    }
    hit.tabs
        .push((Rect::new(info.x, 5, info.width, 1), Tab::Review));
}

fn compact(s: &mut Screen, app: &App, w: u16) {
    let frame = app.current();
    let h = &frame.host;
    let saved = &app.history[app.position];
    let cell = w / 4;
    s.strip(0, 1, w, PANEL);
    s.strip(0, 2, w, PANEL);
    let used = 100.0 * h.memory_used as f64 / h.memory_total.max(1) as f64;
    let flagged = h
        .detection
        .as_ref()
        .map(|v| format_compact!("{}", v.flagged))
        .unwrap_or_else(|| "—".into());
    for (col, row, label, val, color) in [
        (
            0,
            1,
            "CPU",
            format_compact!("{}%", percent(h.cpu_percent)),
            GREEN,
        ),
        (1, 1, "RAM", format_compact!("{used:.1}%"), BLUE),
        (
            2,
            1,
            if saved.partial { "READ~" } else { "READ" },
            speed(saved.io.map(|v| v.read), h.io_enabled),
            VIOLET,
        ),
        (
            2,
            2,
            if saved.partial { "WRITE~" } else { "WRITE" },
            speed(saved.io.map(|v| v.write), h.io_enabled),
            AMBER,
        ),
        (
            3,
            1,
            "TASKS",
            format_compact!("{}", frame.processes.len()),
            FG,
        ),
        (3, 2, "REVIEW", flagged, AMBER),
    ] {
        let x = cell * col + 1;
        s.put(x, row, 6, label, bold(color));
        s.right(x, row, cell - 2, val, fg(FG));
    }
    charts::meter(
        s,
        1,
        2,
        cell - 2,
        f64::from(h.cpu_percent.unwrap_or_default()),
        GREEN,
    );
    charts::meter(s, cell + 1, 2, cell - 2, used, BLUE);
    for x in [cell, 2 * cell, 3 * cell] {
        for y in 1..=2 {
            s.cell(x, y, "│", fg(BORDER));
        }
    }
}

fn core_grid(s: &mut Screen, app: &App, area: Rect, label: bool, hit: &mut HitMap) -> u16 {
    let host = &app.current().host;
    let w = area.width;
    let n = host.cores.len();
    let mut y = area.y;
    if label {
        s.put(1, y, 15, "LOGICAL CPUs", bold(DIM));
        let latest = app.history.range(..=app.position).rev().find_map(|f| {
            f.host()
                .spikes
                .iter()
                .max_by(|a, b| a.rise().total_cmp(&b.rise()))
                .map(|v| (f.timestamp(), *v))
        });
        let limit = w.saturating_sub(if w >= 82 { 40 } else { 17 });
        if let Some((time, spike)) = latest {
            let msg = if w >= 83 {
                format_compact!(
                    "▲ SPIKE   CPU {}   {:.0} → {:.0}%   +{:.0} pp   {}",
                    spike.core,
                    spike.previous_percent,
                    spike.cpu_percent,
                    spike.rise(),
                    utc(time)
                )
            } else {
                format_compact!("▲ SPIKE   CPU {}   +{:.0} pp", spike.core, spike.rise())
            };
            let end = s.put(
                16,
                y,
                limit,
                msg,
                fg(if time == app.current().timestamp_ms {
                    CORAL
                } else {
                    AMBER
                }),
            );
            if let Some(i) = app
                .history
                .range(..=app.position)
                .rposition(|f| f.timestamp() == time)
            {
                hit.spikes
                    .push((Rect::new(16, y, end - 16, 1), i, spike.core));
            }
        } else {
            let peak = host.cores.iter().flatten().copied().reduce(f32::max);
            let msg = peak.map_or_else(
                || "Sampling…".into(),
                |v| format_compact!("Busiest {v:.1}%   ·   No recent spikes"),
            );
            s.put(16, y, limit, msg, fg(DIM));
        }
        if w >= 82 {
            s.right(w - 22, y, 21, "5 Details   h Hide", fg(DIM));
            hit.tabs.push((Rect::new(w - 22, y, 13, 1), Tab::Cores));
        }
        y += 1;
    }
    let max_cols = (w / 25).max(1) as usize;
    let rows = n.div_ceil(max_cols).min(area.height as usize);
    let columns = n.div_ceil(rows).min(max_cols);
    let cap = rows * columns;
    for (i, &value) in host.cores.iter().take(cap).enumerate() {
        let row = y + (i / columns) as u16;
        let col = i % columns;
        let x = (col * w as usize / columns) as u16;
        let end = ((col + 1) * w as usize / columns) as u16;
        let cell = end - x;
        if i + 1 == cap && n > cap {
            s.put(
                x + 1,
                row,
                cell - 2,
                format_compact!("+{} more  ·  5 Cores", n - i),
                fg(BLUE),
            );
            hit.tabs.push((Rect::new(x, row, cell, 1), Tab::Cores));
            break;
        }
        let id = host.core_id(i);
        let spike = host.spiked(id);
        if col != 0 {
            s.cell(x, row, "│", fg(BORDER));
        }
        s.put(
            x + 1,
            row,
            4,
            format_compact!("{id:02}"),
            if spike { bold(CORAL) } else { fg(DIM) },
        );
        let inset = if id >= 100 { 6 } else { 4 };
        charts::core_strip(s, app, id, x + inset, row, cell - inset - 8);
        s.right(
            end - 7,
            row,
            6,
            format_compact!("{}%", percent(value)),
            bold(heat(value)),
        );
        hit.cpus.push((Rect::new(x, row, cell, 1), id));
    }
    (y - area.y) + rows as u16
}
fn totals(s: &mut Screen, app: &App, w: u16, y: u16) {
    let mut rss = 0_u64;
    let mut threads = 0_u64;
    let mut cpu = None;
    let mut missing = false;
    for row in &app.rows {
        let p = &app.current().processes[row.index];
        rss = rss.saturating_add(p.rss_bytes);
        threads += u64::from(p.threads);
        if let Some(v) = p.cpu_percent {
            *cpu.get_or_insert(0.0) += v;
        } else {
            missing = true;
        }
    }
    let prefix = if missing && cpu.is_some() { "~" } else { "" };
    s.strip(0, y, w, PANEL);
    s.put(1, y, 7, "Listed", bold(GREEN));
    s.put(
        9,
        y,
        w - 10,
        format_compact!(
            "CPU {prefix}{}%   RSS {}   {} threads",
            percent(cpu),
            bytes(rss),
            threads
        ),
        fg(FG),
    );
}

fn status(s: &mut Screen, app: &App, w: u16, y: u16) {
    let frame = app.current();
    let mut left = if app.tab == Tab::Activity {
        format_compact!("{} events", app.len())
    } else {
        format_compact!(
            "{}/{}  {}{}",
            app.len(),
            frame.processes.len(),
            app.view.sort.label(),
            if app.view.sort.descending(app.view.reverse) {
                "↓"
            } else {
                "↑"
            }
        )
    };
    if let Some(key) = app.view.root {
        left = format_compact!("Branch {}  {left}", key.pid);
    }
    if app.follow.is_some() {
        left.push_str("  FOLLOW");
    }
    if let Some(base) = &app.baseline
        && app.tab != Tab::Activity
    {
        left.push_str(&format_compact!("  BASE {}", utc(base.timestamp_ms)));
    }
    if let Some(watch) = &app.watch {
        left.push_str("  WATCH ");
        left.push_str(&clean(watch.text()));
    }
    if !app.query.is_empty()
        && app.editor.is_none()
        && app.watch.as_ref().is_none_or(|w| w.text() != app.query)
    {
        left.push_str("  / ");
        left.push_str(&app.query);
    }

    let mut right = format_compact!("scan {:.2}ms", frame.scan_us as f64 / 1000.0);
    if frame.host.skipped > 0 {
        right = format_compact!("{} skipped  {right}", frame.host.skipped);
    }
    if w >= 84 && !app.paused {
        right = format_compact!("{}   {right}", frame.platform.label());
    }
    if app.paused || app.replay {
        right = format_compact!(
            "history {}/{}  {right}",
            app.position + 1,
            app.history.len()
        );
    }
    let rw = (right.width() as u16).min(w.saturating_sub(16));
    let lw = w.saturating_sub(rw + 4);
    s.put(
        1,
        y,
        lw,
        &left,
        fg(
            if app.query.is_empty()
                && app.baseline.is_none()
                && app.watch.is_none()
                && app.view.root.is_none()
            {
                DIM
            } else {
                AMBER
            },
        ),
    );
    if left.width() > lw as usize {
        s.put(lw, y, 1, "…", fg(DIM));
    }
    s.right(
        w - rw - 1,
        y,
        rw,
        right,
        fg(if frame.host.skipped > 0 { AMBER } else { DIM }),
    );
}
