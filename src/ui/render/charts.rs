use super::*;

const BARS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

struct Bar {
    x: u16,
    width: u16,
    index: usize,
    load: f32,
    spike: bool,
}

/// Cover the entire retained window up to the cursor. Keep the current
/// reading in its own bar. Group older samples only when cells run out.
/// Within a group, prefer the highest recorded spike, then the peak load.
/// Preserve the actual sample index so a click shows exactly what was drawn.
fn bars(app: &App, core: Option<u32>, width: u16) -> impl Iterator<Item = Bar> + '_ {
    let width = usize::from(width);
    let n = app.position + 1;
    let cells = width.min(n * (width / 44).clamp(1, 3));
    let columns = n.min(cells);
    (0..columns).filter_map(move |column| {
        let samples = if column + 1 == columns {
            n - 1..n
        } else {
            let boundary = |i| i * (n - 1) / (columns - 1);
            boundary(column)..boundary(column + 1)
        };
        let (index, load, spike) = samples
            .filter_map(|index| {
                let host = app.history[index].host();
                let load = core.map_or(host.cpu_percent, |id| host.load(id))?;
                Some((index, load, core.is_some_and(|id| host.spiked(id))))
            })
            .max_by(|a, b| a.2.cmp(&b.2).then_with(|| a.1.total_cmp(&b.1)))?;
        let start = column * cells / columns;
        let end = (column + 1) * cells / columns;
        Some(Bar {
            x: (width - cells + start) as u16,
            width: (end - start) as u16,
            index,
            load,
            spike,
        })
    })
}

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
    let base = area.bottom() - 1;
    s.fill(area.x, base, area.width, "·", fg(BORDER));
    hit.times
        .reserve((app.position + 1).min(usize::from(area.width)));
    for bar in bars(app, core, area.width) {
        let x = area.x + bar.x;
        hit.times
            .push((Rect::new(x, area.y, bar.width, area.height), bar.index));
        let color = if bar.spike {
            CORAL
        } else {
            heat(Some(bar.load))
        };
        let height = (bar.load.clamp(0.0, 100.0) * f32::from(area.height) * 0.08).round() as u16;
        let height = height.max(u16::from(bar.load > 0.0));
        for j in 0..height.div_ceil(8) {
            let amount = (height - 8 * j).min(8);
            let tip = height <= (j + 1) * 8;
            let paint = if tip || bar.spike { color } else { SHADE };
            if bar.spike && tip && *NO_COLOR {
                s.fill(x, base - j, bar.width, "▲", bold(paint));
            } else {
                s.fill(x, base - j, bar.width, BARS[amount as usize], fg(paint));
            }
        }
    }
}

pub(super) fn core_strip(s: &mut Screen, app: &App, id: u32, x: u16, y: u16, width: u16) {
    s.fill(x, y, width, "·", fg(BORDER));
    for bar in bars(app, Some(id), width) {
        let glyph = if bar.spike {
            "▲"
        } else if bar.load == 0.0 {
            "·"
        } else {
            BARS[((bar.load * 0.08).ceil() as usize).clamp(1, 8)]
        };
        let paint = if bar.spike {
            bold(BASE).bg(CORAL)
        } else {
            fg(heat(Some(bar.load)))
        };
        let col = x + bar.x;
        if bar.spike && bar.width > 1 {
            s.fill(col, y, bar.width, " ", paint);
            s.cell(col + bar.width / 2, y, glyph, paint);
        } else {
            s.fill(col, y, bar.width, glyph, paint);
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
