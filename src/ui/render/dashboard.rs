use super::*;

pub(super) fn draw(s: &mut Screen, app: &App, area: Rect, hit: &mut HitMap) -> u16 {
    let (w, h) = (area.width, area.height);
    title(s, app, w, hit);
    let mut y = 1;
    if h >= 12 && w >= 72 {
        meters(s, app, w);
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
    if app.show_cores && h >= 12 {
        let space = (h - y - 6).min(h / 3);
        y += cores(s, app, w, y, space);
    }
    status(s, app, w, y);
    if app.tab != Tab::Activity
        && w >= 56
        && h >= 12
        && !app.rows.is_empty()
        && (app.view.root.is_some() || !app.view.filter.is_empty())
    {
        y += 1;
        totals(s, app, w, y);
    }
    y + 1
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

fn title(s: &mut Screen, app: &App, w: u16, hit: &mut HitMap) {
    let frame = app.current();
    s.strip(0, 0, w, PANEL);
    let mut x = s.put(
        0,
        0,
        w,
        if w >= 52 { " RUSTYMON " } else { " RM " },
        bold(BASE).bg(GREEN),
    ) + 1;
    let tabs = if w >= 65 {
        [" 1 Processes ", " 2 Tree ", " 3 Activity "]
    } else if w >= 46 {
        [" List ", " Tree ", " Events "]
    } else {
        [" 1 ", " 2 ", " 3 "]
    };
    for (tab, label) in [Tab::Processes, Tab::Tree, Tab::Activity]
        .into_iter()
        .zip(tabs)
    {
        let style = if tab == app.tab {
            bold(GREEN).bg(FOCUS)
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
        ("● REC", CORAL)
    } else {
        ("● LIVE", GREEN)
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
        right -= 2;
    }
    if right.saturating_sub(x) >= 17 {
        let interval = format_compact!("{}ms", app.interval_ms);
        right -= interval.len() as u16;
        s.put(right, 0, 8, &interval, fg(FG));
        right -= 2;
    }
    s.right(x, 0, right.saturating_sub(x), mode, bold(color));
}

fn meters(s: &mut Screen, app: &App, w: u16) {
    let frame = app.current();
    let host = &frame.host;
    let threads: u64 = frame.processes.iter().map(|p| u64::from(p.threads)).sum();
    let mut io = None::<crate::model::Io>;
    let mut partial = false;
    for p in &frame.processes {
        let Some(v) = p.io_bytes_per_sec else {
            partial |= p.io_bytes.is_none();
            continue;
        };
        let total = io.get_or_insert_default();
        total.read = total.read.saturating_add(v.read);
        total.write = total.write.saturating_add(v.write);
    }
    let width = u32::from(w);
    let a = (width * 27 / 100) as u16;
    let b = (width * 56 / 100) as u16;
    let c = (width * 79 / 100) as u16;
    for x in [a, b, c] {
        for y in 1..=2 {
            s.put(x, y, 1, "│", fg(MUTE));
        }
    }
    let color = heat(host.cpu_percent);
    s.put(1, 1, 4, "CPU", bold(GREEN));
    s.right(
        5,
        1,
        a - 6,
        if a >= 23 {
            format_compact!("{}%  {} cores", percent(host.cpu_percent), host.cores.len())
        } else {
            format_compact!("{}%  ×{}", percent(host.cpu_percent), host.cores.len())
        },
        bold(color),
    );
    let size = (a - 2).min(96);
    let start = (app.position + 1).saturating_sub(size as usize);
    let cpu_trend = sparkline(
        app.history
            .range(start..=app.position)
            .map(|f| f.host().cpu_percent.map(f64::from)),
        100.0,
    );
    s.put(1, 2, size, "·".repeat(size as usize), fg(MUTE));
    s.right(1, 2, size, cpu_trend, fg(GREEN));

    s.put(a + 2, 1, 3, "RAM", bold(BLUE));
    s.right(
        a + 6,
        1,
        b - a - 7,
        format_compact!("{} / {}", bytes(host.memory_used), bytes(host.memory_total)),
        bold(FG),
    );
    let pct = 100.0 * host.memory_used as f64 / host.memory_total.max(1) as f64;
    meter(s, a + 2, 2, b - a - 10, pct, BLUE);
    s.right(b - 7, 2, 6, format_compact!("{pct:.1}%"), fg(BLUE));

    let speed = |v: Option<u64>| {
        v.map(|n| format_compact!("{}/s", bytes(n)))
            .unwrap_or_else(|| {
                if host.io_enabled {
                    "—".into()
                } else {
                    "off".into()
                }
            })
    };
    let read = speed(io.map(|v| v.read));
    let write = speed(io.map(|v| v.write));
    let partial = partial && host.io_enabled;
    s.put(
        b + 2,
        1,
        6,
        if partial { "READ~" } else { "READ" },
        bold(VIOLET),
    );
    s.put(
        b + 2,
        2,
        6,
        if partial { "WRITE~" } else { "WRITE" },
        bold(AMBER),
    );
    s.right(b + 8, 1, c - b - 9, read, fg(FG));
    s.right(b + 8, 2, c - b - 9, write, fg(FG));
    s.put(c + 2, 1, 5, "TASKS", bold(FG));
    s.put(
        c + 2,
        2,
        7,
        if w >= 86 { "THREADS" } else { "THR" },
        fg(DIM),
    );
    s.right(
        c + 7,
        1,
        w - c - 8,
        frame.processes.len().to_string(),
        bold(FG),
    );
    s.right(c + 7, 2, w - c - 8, threads.to_string(), fg(FG));
}

fn meter(s: &mut Screen, x: u16, y: u16, w: u16, pct: f64, color: Color) {
    let full = ((pct.clamp(0.0, 100.0) / 100.0) * f64::from(w)).round() as u16;
    s.put(x, y, w, "─".repeat(w as usize), fg(MUTE));
    s.put(x, y, w, "━".repeat(full as usize), bold(color));
}

fn cores(s: &mut Screen, app: &App, w: u16, y: u16, height: u16) -> u16 {
    let cpus = &app.current().host.cores;
    let max_columns = (w / 18).max(1);
    let count = cpus
        .len()
        .div_ceil(max_columns as usize)
        .min(height as usize) as u16;
    if count == 0 {
        return 0;
    }
    let columns = cpus
        .len()
        .div_ceil(count as usize)
        .min(max_columns as usize) as u16;
    let cell = w / columns;
    let limit = usize::from(count * columns);
    for (i, cpu) in cpus.iter().take(limit).enumerate() {
        let row = y + i as u16 / columns;
        let x = i as u16 % columns * cell;
        s.strip(x, row, cell, PANEL);
        if i + 1 == limit && cpus.len() > limit {
            s.put(
                x + 1,
                row,
                cell - 2,
                format_compact!("+{} CPUs", cpus.len() - i),
                fg(DIM),
            );
            break;
        }
        s.put(x + 1, row, 4, format_compact!("#{i}"), fg(DIM));
        meter(
            s,
            x + 5,
            row,
            cell - 13,
            f64::from(cpu.unwrap_or(0.0)),
            heat(*cpu),
        );
        s.right(
            x + cell - 7,
            row,
            6,
            format_compact!("{}%", percent(*cpu)),
            fg(heat(*cpu)),
        );
    }
    count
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
        right = format_compact!(
            "{}  up {}  {right}",
            frame.platform.label(),
            age(frame.host.uptime_secs)
        );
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
