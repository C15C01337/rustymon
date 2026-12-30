use super::*;

const BARS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

pub(super) fn steps(width: u16) -> u16 {
    (width / 44).clamp(1, 3)
}

/// A history chart uses a fixed number of cells per sample, so a mouse click
/// always maps to an actual reading. Missing samples leave gaps in the graph.
pub(super) fn load_chart(
    s: &mut Screen,
    app: &App,
    area: Rect,
    core: Option<u32>,
    hit: &mut HitMap,
) {
    if area.is_empty() {
        return;
    }
    let step = steps(area.width);
    let count = (app.position + 1).min((area.width / step) as usize);
    let first = app.position + 1 - count;
    let left = area.right() - count as u16 * step;
    let base = area.bottom() - 1;
    s.fill(area.x, base, area.width, "·", fg(BORDER));
    hit.times.push((
        Rect::new(left, area.y, area.right() - left, area.height),
        first,
        step,
    ));
    for (offset, frame) in app.history.range(first..=app.position).enumerate() {
        let h = frame.host();
        let Some(load) = core.map_or(h.cpu_percent, |id| h.load(id)) else {
            continue;
        };
        let spike = core.is_some_and(|id| h.spikes.iter().any(|v| v.core == id));
        let color = if spike { CORAL } else { heat(Some(load)) };
        let height = (load.clamp(0.0, 100.0) * f32::from(area.height) * 0.08).round() as u16;
        let height = height.max(u16::from(load > 0.0));
        let x = left + offset as u16 * step;
        for j in 0..height.div_ceil(8) {
            let amount = (height - 8 * j).min(8);
            let tip = height <= (j + 1) * 8;
            let paint = if tip || spike { color } else { SHADE };
            s.fill(x, base - j, step, BARS[amount as usize], fg(paint));
        }
    }
}

pub(super) fn core_strip(s: &mut Screen, app: &App, id: u32, x: u16, y: u16, width: u16) {
    let step = steps(width);
    let first = (app.position + 1).saturating_sub((width / step) as usize);
    let n = (app.position + 1 - first) as u16 * step;
    let left = x + width - n;
    s.fill(x, y, width - n, "·", fg(BORDER));
    for (offset, f) in app.history.range(first..=app.position).enumerate() {
        let host = f.host();
        let Some(load) = host.load(id) else {
            continue;
        };
        let spike = host.spikes.iter().any(|v| v.core == id);
        let glyph = if spike {
            "▲"
        } else if load == 0.0 {
            "·"
        } else {
            BARS[((load * 0.08).ceil() as usize).clamp(1, 8)]
        };
        let paint = if spike {
            bold(BASE).bg(CORAL)
        } else {
            fg(heat(Some(load)))
        };
        let col = left + offset as u16 * step;
        if spike && step > 1 {
            s.fill(col, y, step, " ", paint);
            s.cell(col + step / 2, y, glyph, paint);
        } else {
            s.fill(col, y, step, glyph, paint);
        }
    }
}

pub(super) fn meter(s: &mut Screen, x: u16, y: u16, w: u16, pct: f64, paint: Color) {
    let fraction = (pct / 100.0).clamp(0.0, 1.0);
    s.fill(x, y, w, "━", fg(BORDER));
    s.fill(
        x,
        y,
        (fraction * f64::from(w)).round() as u16,
        "━",
        bold(paint),
    );
}
