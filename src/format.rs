use compact_str::{CompactString, format_compact};

/// Short IEC units keep the table readable on an 80-column terminal.
pub fn bytes(n: u64) -> CompactString {
    let mut value = n as f64;
    let mut unit = "B";
    for suffix in ["K", "M", "G", "T", "P", "E"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = suffix;
    }
    if value >= 100.0 || unit == "B" {
        format_compact!("{value:.0}{unit}")
    } else {
        format_compact!("{value:.1}{unit}")
    }
}

pub fn delta(n: Option<i64>) -> CompactString {
    match n {
        None => "—".into(),
        Some(0) => "·".into(),
        Some(v) => format_compact!(
            "{}{}",
            if v > 0 { "+" } else { "-" },
            bytes(v.unsigned_abs())
        ),
    }
}

pub fn percent(pct: Option<f32>) -> CompactString {
    match pct {
        None => "—".into(),
        Some(v) if v >= 1000.0 => format_compact!("{v:.0}"),
        Some(v) => format_compact!("{v:.1}"),
    }
}

pub fn points(value: Option<f32>) -> CompactString {
    match value {
        None => "—".into(),
        Some(n) if n.abs() < 0.05 => "·".into(),
        Some(n) if n.abs() >= 1000.0 => format_compact!("{n:+.0}"),
        Some(n) => format_compact!("{n:+.1}"),
    }
}

pub fn rate(value: Option<u64>) -> CompactString {
    match value {
        None => "—".into(),
        Some(0) => "·".into(),
        Some(n) => bytes(n),
    }
}

pub fn age(secs: u64) -> CompactString {
    match secs {
        0..60 => format_compact!("{secs}s"),
        60..3600 => format_compact!("{}m{:02}s", secs / 60, secs % 60),
        3600..86400 => format_compact!("{}h{:02}m", secs / 3600, secs / 60 % 60),
        86400..8_640_000 => format_compact!("{}d{:02}h", secs / 86400, secs / 3600 % 24),
        _ => format_compact!("{}d", secs / 86400),
    }
}

/// Keep the half-second edge visible at the default refresh rate.
pub fn span(ms: u64) -> CompactString {
    if (1..1000).contains(&ms) {
        return format_compact!("{ms}ms");
    }
    if ms >= 3_600_000 || ms % 1000 < 100 {
        return age(ms / 1000);
    }
    let tenth = ms / 100 % 10;
    if ms < 60_000 {
        format_compact!("{}.{tenth}s", ms / 1000)
    } else {
        format_compact!("{}m{:02}.{tenth}s", ms / 60_000, ms / 1000 % 60)
    }
}

pub fn utc(timestamp_ms: u64) -> CompactString {
    let seconds = timestamp_ms / 1000;
    format_compact!(
        "{:02}:{:02}:{:02}",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_readable_magnitudes() {
        assert_eq!(span(0), "0s");
        assert_eq!(span(50), "50ms");
        assert_eq!(span(29_500), "29.5s");
        assert_eq!(span(60_000), "1m00s");
        assert_eq!(span(299_500), "4m59.5s");
        assert_eq!(age(86465), "1d00h");
        assert_eq!(age(3661), "1h01m");
        assert_eq!(bytes(1536), "1.5K");
        assert_eq!(delta(Some(-2048)), "-2.0K");
        assert_eq!(percent(None), "—");
        assert_eq!(rate(Some(0)), "·");
        assert_eq!(utc(86_400_000 + 1234), "00:00:01");
    }
}
