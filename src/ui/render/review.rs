//! A score orders the queue. Every match keeps its own reason and weight.
use super::*;

fn level(score: u8) -> &'static str {
    match score {
        70.. => "HIGH",
        40.. => "MED",
        1.. => "LOW",
        _ => "—",
    }
}

pub(super) fn summary(s: &mut Screen, app: &App, area: Rect) -> u16 {
    let w = area.width;
    let Some(c) = &app.current().host.detection else {
        let why = if app.replay {
            "This capture has no rule data"
        } else {
            "Detection disabled by --no-detect"
        };
        s.put(1, 1, w - 2, why, fg(AMBER));
        return 1;
    };
    if w < 78 || area.height < 17 {
        s.put(
            1,
            1,
            w - 2,
            format_compact!(
                "{} flagged  ·  {} checked  ·  {} rules  ·  {}/{} paths",
                c.flagged,
                c.checked,
                c.rules,
                c.paths,
                c.checked
            ),
            fg(AMBER),
        );
        return 1;
    }
    let mut counts = [0; 3];
    for p in &app.current().processes {
        match p.risk() {
            70.. => counts[0] += 1,
            40.. => counts[1] += 1,
            1.. => counts[2] += 1,
            _ => {}
        }
    }
    let mut x = 0;
    for (i, (label, value, color)) in [
        ("HIGH", format_compact!("{}   70–100", counts[0]), CORAL),
        ("MEDIUM", format_compact!("{}   40–69", counts[1]), AMBER),
        ("LOW", format_compact!("{}   1–39", counts[2]), BLUE),
        (
            "IMAGE PATHS",
            format_compact!("{} / {}", c.paths, c.checked),
            if c.paths == c.checked { GREEN } else { AMBER },
        ),
        ("RULES", format_compact!("{} active", c.rules), VIOLET),
    ]
    .into_iter()
    .enumerate()
    {
        let right = ((i + 1) * usize::from(w) / 5) as u16;
        let inner = s.card(Rect::new(x, 1, right - x, 3), label, color);
        s.put(inner.x, inner.y, inner.width, value, bold(FG));
        x = right;
    }
    3
}

pub(super) fn draw(s: &mut Screen, app: &mut App, header: Rect, hit: &mut HitMap) {
    let w = header.width;
    let name_x = if w >= 52 { 23 } else { 17 };
    let name_w = (w / 5).clamp(8, 24);
    let rule_x = name_x + name_w + 1;
    let rule_w = (w.saturating_sub(rule_x + 1)).min(23);
    let reason_x = rule_x + rule_w + 1;
    let cpu = w >= 100;
    let reason_w = w.saturating_sub(reason_x + if cpu { 18 } else { 1 });
    s.strip(0, header.y, w, HEADER);
    for (x, width, field, label) in [
        (2, 8, Sort::Risk, "RISK"),
        (name_x - 9, 8, Sort::Pid, "PID"),
        (name_x, name_w, Sort::Name, "PROCESS"),
        (w - 16, 7, Sort::Cpu, "CPU%"),
        (w - 8, 7, Sort::Mem, "RSS"),
    ] {
        if !cpu && matches!(field, Sort::Cpu | Sort::Mem) {
            continue;
        }
        let active = field == app.view.sort;
        let arrow = if !active {
            ""
        } else if field.descending(app.view.reverse) {
            "↓"
        } else {
            "↑"
        };
        let text = format_compact!("{label}{arrow}");
        if matches!(field, Sort::Cpu | Sort::Mem | Sort::Pid) {
            s.right(
                x,
                header.y,
                width,
                text,
                if active { bold(GREEN) } else { bold(DIM) },
            );
        } else {
            s.put(
                x,
                header.y,
                width,
                text,
                if active { bold(GREEN) } else { bold(DIM) },
            );
        }
        hit.columns.push((Rect::new(x, header.y, width, 1), field));
    }
    s.put(rule_x, header.y, rule_w, "TOP RULE", bold(DIM));
    let show_parent = reason_w < 36;
    s.put(
        reason_x,
        header.y,
        reason_w,
        if show_parent { "PARENT" } else { "REASON" },
        bold(DIM),
    );
    let bottom = hit.body.bottom();
    let mut body = hit.body;
    let breakdown = !app.inspect && body.height >= 10 && !app.rows.is_empty() && w >= 54;
    if breakdown {
        let available = body.height.saturating_sub(7).max(3);
        body.height = (app.len().min(available as usize) as u16).max(1);
    } else if app.rows.is_empty() && body.height >= 8 {
        body.height = 4;
    } else if app.inspect && w >= 54 && app.len() + 6 <= body.height as usize {
        body.height = app.len() as u16;
    }
    hit.body = body;
    app.ensure_visible(body.height as usize);
    if app.rows.is_empty() {
        let text = if app.current().host.detection.is_none() {
            "No rule data"
        } else if app.view.root.is_some() || !app.view.filter.is_empty() {
            "No matching rows  ·  Esc clears filter"
        } else {
            "No processes currently match the active rules"
        };
        s.put(
            w.saturating_sub(text.width() as u16) / 2,
            body.y + body.height / 2,
            w,
            text,
            fg(DIM),
        );
    }
    for (i, row) in app
        .rows
        .iter()
        .enumerate()
        .skip(app.offset)
        .take(body.height as usize)
    {
        let p = &app.current().processes[row.index];
        let y = body.y + (i - app.offset) as u16;
        let paint = risk_color(p.risk());
        if i == app.selected {
            s.strip(0, y, w, FOCUS);
            s.cell(0, y, "▌", bold(GREEN));
        } else if i % 2 == 1 {
            s.strip(0, y, w, STRIPE);
        }
        s.put(
            2,
            y,
            5,
            format_compact!(" {:>3} ", p.risk()),
            bold(BASE).bg(paint),
        );
        if w >= 52 {
            s.put(8, y, 4, level(p.risk()), bold(paint));
        }
        s.right(name_x - 9, y, 8, format_compact!("{}", p.pid), fg(DIM));
        s.clipped(name_x, y, name_w, &p.name, bold(FG));
        if let Some(f) = p.findings().first() {
            let extra = if p.findings().len() > 1 {
                format_compact!(" +{}", p.findings().len() - 1)
            } else {
                "".into()
            };
            s.clipped(
                rule_x,
                y,
                rule_w,
                format_compact!("{}{extra}", f.rule),
                fg(paint),
            );
            if show_parent {
                let name = app
                    .current()
                    .parent(p)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| format_compact!("PID {}", p.ppid));
                s.clipped(reason_x, y, reason_w, name, fg(DIM));
            } else {
                s.clipped(reason_x, y, reason_w, &f.reason, fg(FG));
            }
        }
        if cpu {
            s.right(
                w - 16,
                y,
                7,
                percent(p.cpu_percent),
                fg(heat(p.cpu_percent)),
            );
            s.right(w - 8, y, 7, bytes(p.rss_bytes), fg(BLUE));
        }
    }
    table::scrollbar(s, app, w, body);
    let mut y = body.bottom() + 1;
    if breakdown && let Some(p) = app.process() {
        let height = (p.findings().len().min(8) as u16 + 5).min(bottom.saturating_sub(y));
        let area = Rect::new(0, y, w, height);
        explain(s, app, p, area);
        y = area.bottom();
    }
    if bottom.saturating_sub(y) >= 11
        && w >= 64
        && let Some(p) = app.process()
    {
        let height = lineage(s, app, p, Rect::new(0, y, w, (bottom - y - 5).min(9)), hit);
        y += height;
    }
    if bottom.saturating_sub(y) >= 4 && w >= 54 {
        recent(s, app, Rect::new(0, y, w, bottom - y), hit);
    }
}

fn explain(s: &mut Screen, app: &App, p: &Process, area: Rect) {
    let paint = risk_color(p.risk());
    let title = format_compact!("{}   /   PID {}   /   {} POINTS", p.name, p.pid, p.risk());
    let inner = s.card(area, &title, paint);
    let parent = app
        .current()
        .parent(p)
        .map(|v| format_compact!("{} ({})", v.name, v.pid))
        .unwrap_or_else(|| format_compact!("PID {}", p.ppid));
    let info = format_compact!(
        "Parent {parent}   ·   Age {}   ·   {} threads   ·   {}",
        age(p.age_secs),
        p.threads,
        p.state.label()
    );
    s.clipped(inner.x, inner.y, inner.width, info, fg(DIM));
    for (i, f) in p
        .findings()
        .iter()
        .take(inner.height.saturating_sub(2) as usize)
        .enumerate()
    {
        let y = inner.y + 1 + i as u16;
        s.put(
            inner.x,
            y,
            5,
            format_compact!("+{}", f.score),
            bold(risk_color(f.score)),
        );
        s.clipped(inner.x + 6, y, 21, &f.rule, bold(FG));
        s.clipped(
            inner.x + 28,
            y,
            inner.width.saturating_sub(28),
            &f.reason,
            fg(FG),
        );
    }
    if inner.height > 1 {
        let hint = if inner.width >= 100 {
            "Enter inspects details   ·   v opens the parent branch   ·   Verify the image and its parent."
        } else {
            "Enter details   ·   v opens the parent branch"
        };
        s.clipped(inner.x, inner.bottom() - 1, inner.width, hint, fg(DIM));
    }
}

fn lineage(s: &mut Screen, app: &App, p: &Process, area: Rect, hit: &mut HitMap) -> u16 {
    let mut chain = vec![p];
    let mut next = app.current().parent(p);
    while let Some(parent) = next {
        if chain.len() >= area.height as usize - 2 || chain.iter().any(|v| v.key() == parent.key())
        {
            break;
        }
        chain.push(parent);
        next = app.current().parent(parent);
    }
    if chain.len() == 1 {
        return 0;
    }
    let height = chain.len() as u16 + 2;
    let inner = s.card(
        Rect::new(area.x, area.y, area.width, height),
        "PROCESS LINEAGE   /   v  TREE",
        BLUE,
    );
    for (level, p) in chain.into_iter().rev().enumerate() {
        let y = inner.y + level as u16;
        let x = inner.x + level as u16 * 2;
        if level > 0 {
            s.put(x, y, 2, "└─", fg(MUTE));
        }
        let style = if p.risk() > 0 {
            bold(risk_color(p.risk()))
        } else {
            fg(FG)
        };
        s.clipped(
            x + 3,
            y,
            inner.right() - x - 30,
            format_compact!("{}  ·  {}", p.name, p.pid),
            style,
        );
        s.right(
            inner.right() - 27,
            y,
            8,
            percent(p.cpu_percent),
            fg(heat(p.cpu_percent)),
        );
        s.put(inner.right() - 19, y, 1, "%", fg(DIM));
        s.right(inner.right() - 18, y, 8, bytes(p.rss_bytes), fg(BLUE));
        s.right(inner.right() - 9, y, 9, age(p.age_secs), fg(DIM));
        hit.processes
            .push((Rect::new(inner.x, y, inner.width, 1), p.key()));
    }
    height
}

fn recent(s: &mut Screen, app: &App, area: Rect, hit: &mut HitMap) {
    let inner = s.card(area, "RECENT ALERTS   /   A  HISTORY", AMBER);
    let mut y = inner.y;
    for (index, entry) in app.visible_alerts().take(inner.height as usize) {
        let p = &entry.event.process;
        s.put(inner.x, y, 8, utc(entry.timestamp), fg(DIM));
        s.put(
            inner.x + 10,
            y,
            5,
            format_compact!("{:>3}", p.risk()),
            bold(risk_color(p.risk())),
        );
        s.right(inner.x + 15, y, 7, p.pid.to_string(), fg(DIM));
        s.clipped(inner.x + 24, y, 19, &p.name, fg(FG));
        if let Some(f) = entry.event.trigger() {
            s.clipped(
                inner.x + 44,
                y,
                (inner.width - 44).min(22),
                &f.rule,
                fg(risk_color(f.score)),
            );
            if inner.width >= 105 {
                s.clipped(inner.x + 68, y, inner.width - 68, &f.reason, fg(DIM));
            }
        }
        hit.alerts
            .push((Rect::new(inner.x, y, inner.width, 1), index));
        y += 1;
    }
    if y == inner.y {
        s.put(
            inner.x,
            y,
            inner.width,
            "New matches will appear here",
            fg(DIM),
        );
    }
}
