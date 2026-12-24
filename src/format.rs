//! Small, dependency-free formatting helpers shared by the UI and CLI reports.
//!
//! Memory values are binary (1 KiB = 1024 B) *estimates* based on summed RSS.
//! Clock timestamps are UTC because muxito does not read timezone data.

/// Short binary size, e.g. `8.2G`, `512.0K`, `0B`.
pub fn fmt_bytes_short(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    if bytes < 1024 {
        return format!("{bytes}B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1}{}", UNITS[unit])
}

/// Binary size with unit, e.g. `1.5 GiB`.
pub fn fmt_bytes_long(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// CPU percentage of one logical core; `N/A` when unavailable.
pub fn fmt_cpu(pct: Option<f32>) -> String {
    match pct {
        Some(v) => format!("{:.0}%", v),
        None => "N/A".to_string(),
    }
}

/// Memory size; `N/A` when unavailable.
pub fn fmt_mem(bytes: Option<u64>) -> String {
    match bytes {
        Some(v) => fmt_bytes_short(v),
        None => "N/A".to_string(),
    }
}

/// `HH:MM:SSZ` (UTC) from epoch milliseconds.
pub fn fmt_clock_utc(ts_ms: u64) -> String {
    let sod = (ts_ms / 1000) % 86_400;
    format!(
        "{:02}:{:02}:{:02}Z",
        sod / 3600,
        (sod % 3600) / 60,
        sod % 60
    )
}

/// Compact age, e.g. `<1s`, `12s`, `2m05s`, `3h10m`, `2d04h`.
pub fn fmt_age_ms(age_ms: u64) -> String {
    let secs = age_ms / 1000;
    if age_ms < 1000 {
        "<1s".to_string()
    } else if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else if secs < 86_400 {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}d{:02}h", secs / 86_400, (secs % 86_400) / 3600)
    }
}

/// Uptime of a tmux session created at `created_epoch_s`.
pub fn fmt_uptime(created_epoch_s: i64, now_ms: u64) -> String {
    if created_epoch_s <= 0 {
        return "N/A".to_string();
    }
    let now_s = (now_ms / 1000) as i64;
    let age = now_s.saturating_sub(created_epoch_s).max(0) as u64;
    fmt_age_ms(age * 1000)
}

/// Truncate to `width` characters, appending `…` when shortened.
pub fn truncate(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Pad (with spaces) or truncate to exactly `width` characters.
pub fn fit(text: &str, width: usize) -> String {
    let t = truncate(text, width);
    let len = t.chars().count();
    if len < width {
        let mut out = t;
        out.push_str(&" ".repeat(width - len));
        out
    } else {
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes() {
        assert_eq!(fmt_bytes_short(0), "0B");
        assert_eq!(fmt_bytes_short(1024), "1.0K");
        assert_eq!(fmt_bytes_short(1024 * 1024), "1.0M");
        assert_eq!(
            fmt_bytes_short(8 * 1024 * 1024 * 1024 + 200 * 1024 * 1024),
            "8.2G"
        );
        assert_eq!(fmt_bytes_long(1536), "1.5 KiB");
        assert_eq!(fmt_mem(None), "N/A");
    }

    #[test]
    fn formats_cpu() {
        assert_eq!(fmt_cpu(Some(184.3)), "184%");
        assert_eq!(fmt_cpu(Some(0.0)), "0%");
        assert_eq!(fmt_cpu(None), "N/A");
    }

    #[test]
    fn formats_clock_and_age() {
        assert_eq!(fmt_clock_utc(0), "00:00:00Z");
        assert_eq!(fmt_clock_utc(3_661_000), "01:01:01Z");
        assert_eq!(fmt_age_ms(500), "<1s");
        assert_eq!(fmt_age_ms(12_400), "12s");
        assert_eq!(fmt_age_ms(125_000), "2m05s");
        assert_eq!(fmt_age_ms(3_600_000 * 2 + 60_000), "2h01m");
        assert_eq!(fmt_age_ms(86_400_000), "1d00h");
        assert_eq!(fmt_uptime(1000, 1000 * 1000 + 61_000), "1m01s");
        assert_eq!(fmt_uptime(0, 0), "N/A");
    }

    #[test]
    fn truncates_and_fits() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello world", 5), "hell…");
        assert_eq!(truncate("hello", 0), "");
        assert_eq!(fit("ab", 4), "ab  ");
        assert_eq!(fit("abcdef", 4), "abc…");
    }
}
