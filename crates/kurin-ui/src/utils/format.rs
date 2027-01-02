use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::i18n::{current_locale, Locale};

/// Parse an RFC 3339 timestamp string into epoch milliseconds.
pub fn parse_rfc3339_ms(ts: &str) -> Option<i64> {
    let dt = OffsetDateTime::parse(ts.trim(), &Rfc3339).ok()?;
    let nanos = dt.unix_timestamp_nanos();
    i64::try_from(nanos.div_euclid(1_000_000)).ok()
}

/// Format a byte count into a human-readable string (e.g. `1.1 GB`).
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{:.0} {}", value, UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Format milliseconds with sub-second precision (e.g. `42ms`, `1.234s`, `2m03.456s`).
pub fn format_precise_ms(ms: f64) -> String {
    if !ms.is_finite() || ms < 0.0 {
        return "0ms".to_string();
    }
    if ms < 1000.0 {
        return format!("{}ms", ms.round() as i64);
    }
    let total_sec = ms / 1000.0;
    let m = (total_sec / 60.0).floor() as u64;
    let s = total_sec - (m as f64) * 60.0;
    if m < 1 {
        format!("{s:.3}s")
    } else {
        format!("{m}m{s:06.3}s")
    }
}

fn format_duration_ms(ms: i64) -> String {
    let clamped = ms.max(0);
    let s = clamped / 1000;
    if s < 60 {
        return format!("{s}s");
    }
    let m = s / 60;
    if m < 60 {
        return format!("{m}m {}s", s % 60);
    }
    format!("{}h {}m", m / 60, m % 60)
}

/// Format elapsed duration between two RFC 3339 timestamps. Returns `None` if either is missing/invalid.
pub fn format_duration_between(start: Option<&str>, end: Option<&str>) -> Option<String> {
    let s = parse_rfc3339_ms(start?)?;
    let e = parse_rfc3339_ms(end?)?;
    Some(format_duration_ms(e - s))
}

/// Format elapsed duration from an RFC 3339 start timestamp to `now_ms`. Returns `None` if missing/invalid.
pub fn format_duration_since(start: Option<&str>, now_ms: i64) -> Option<String> {
    let s = parse_rfc3339_ms(start?)?;
    Some(format_duration_ms(now_ms - s))
}

/// Format an RFC 3339 timestamp as `YYYY-MM-DD HH:MM:SS` (UTC). Falls back to input on parse failure.
pub fn format_absolute(ts: &str) -> String {
    let Ok(dt) = OffsetDateTime::parse(ts.trim(), &Rfc3339) else {
        return ts.to_string();
    };
    let utc = dt.to_offset(time::UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        utc.year(),
        u8::from(utc.month()),
        utc.day(),
        utc.hour(),
        utc.minute(),
        utc.second()
    )
}

/// Format an RFC 3339 timestamp as relative age against `now_ms`.
pub fn format_relative(ts: &str, now_ms: i64) -> String {
    let Some(then_ms) = parse_rfc3339_ms(ts) else {
        return ts.to_string();
    };
    let diff_sec = (now_ms - then_ms) / 1000;
    let is_zh = matches!(current_locale(), Locale::ZhCn);
    if diff_sec.abs() < 5 {
        return if is_zh { "刚刚" } else { "just now" }.to_string();
    }
    let future = diff_sec < 0;
    let abs_sec = diff_sec.abs();
    let (val, zh_unit, en_unit) = if abs_sec < 60 {
        (abs_sec, "秒", "s")
    } else if abs_sec < 3600 {
        (abs_sec / 60, "分钟", "m")
    } else if abs_sec < 86_400 {
        (abs_sec / 3600, "小时", "h")
    } else {
        (abs_sec / 86_400, "天", "d")
    };
    if is_zh {
        if future {
            format!("{val} {zh_unit}后")
        } else {
            format!("{val} {zh_unit}前")
        }
    } else if future {
        format!("in {val}{en_unit}")
    } else {
        format!("{val}{en_unit} ago")
    }
}

/// Format log timestamp as `HH:MM:SS.mmm` (UTC). Falls back to input on parse failure.
pub fn format_log_time_absolute(ts: &str) -> String {
    let Ok(dt) = OffsetDateTime::parse(ts.trim(), &Rfc3339) else {
        return ts.to_string();
    };
    let utc = dt.to_offset(time::UtcOffset::UTC);
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        utc.hour(),
        utc.minute(),
        utc.second(),
        utc.millisecond()
    )
}

/// Format log timestamp relative to operation start: `+MM:SS.mmm` (or `+H:MM:SS.mmm` when >= 1h).
pub fn format_log_time_relative(ts: &str, start_ts: Option<&str>) -> String {
    let Some(t_ms) = parse_rfc3339_ms(ts) else {
        return "+00:00.000".to_string();
    };
    let start_ms = start_ts.and_then(parse_rfc3339_ms).unwrap_or(t_ms);
    let total_ms = (t_ms - start_ms).max(0);
    let ms_part = total_ms % 1000;
    let total_sec = total_ms / 1000;
    let sec = total_sec % 60;
    let min = (total_sec / 60) % 60;
    let hr = total_sec / 3600;
    if hr > 0 {
        format!("+{hr}:{min:02}:{sec:02}.{ms_part:03}")
    } else {
        format!("+{min:02}:{sec:02}.{ms_part:03}")
    }
}

/// Format log timestamp as `YYYY-MM-DDTHH:MM:SS.mmmZ`. Falls back to input on parse failure.
pub fn format_log_time_utc(ts: &str) -> String {
    let Ok(dt) = OffsetDateTime::parse(ts.trim(), &Rfc3339) else {
        return ts.to_string();
    };
    let utc = dt.to_offset(time::UtcOffset::UTC);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        utc.year(),
        u8::from(utc.month()),
        utc.day(),
        utc.hour(),
        utc.minute(),
        utc.second(),
        utc.millisecond()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{set_locale, Locale};

    #[test]
    fn bytes_formatting() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(1024 * 1024 * 120), "120 MB");
        assert_eq!(
            format_bytes(1024 * 1024 * 1024 + 100 * 1024 * 1024),
            "1.1 GB"
        );
    }

    #[test]
    fn precise_ms_formatting() {
        assert_eq!(format_precise_ms(-5.0), "0ms");
        assert_eq!(format_precise_ms(f64::NAN), "0ms");
        assert_eq!(format_precise_ms(42.4), "42ms");
        assert_eq!(format_precise_ms(1234.0), "1.234s");
        assert_eq!(format_precise_ms(63_456.0), "1m03.456s");
    }

    #[test]
    fn rfc3339_and_durations() {
        let start = "2026-10-27T08:21:03.412Z";
        let end = "2026-10-27T08:22:45.412Z";
        let start_ms = parse_rfc3339_ms(start).unwrap();
        assert!(parse_rfc3339_ms("invalid").is_none());
        assert_eq!(
            format_duration_between(Some(start), Some(end)),
            Some("1m 42s".to_string())
        );
        assert_eq!(format_duration_between(Some(start), None), None);
        assert_eq!(format_duration_between(None, Some(end)), None);
        assert_eq!(
            format_duration_since(Some(start), start_ms + 45_000),
            Some("45s".to_string())
        );
        assert_eq!(
            format_duration_since(Some(start), start_ms + 7_380_000),
            Some("2h 3m".to_string())
        );
    }

    #[test]
    fn timestamps_formatting() {
        let ts = "2026-10-27T08:21:03.412Z";
        assert_eq!(format_absolute(ts), "2026-10-27 08:21:03");
        assert_eq!(format_log_time_absolute(ts), "08:21:03.412");
        assert_eq!(format_log_time_utc(ts), "2026-10-27T08:21:03.412Z");
        assert_eq!(
            format_log_time_relative("2026-10-27T08:22:45.793Z", Some(ts)),
            "+01:42.381"
        );
        assert_eq!(
            format_log_time_relative("2026-10-27T09:22:05.793Z", Some(ts)),
            "+1:01:02.381"
        );
        assert_eq!(format_absolute("bad-ts"), "bad-ts");
        assert_eq!(format_log_time_utc("bad-ts"), "bad-ts");
    }

    #[test]
    fn relative_formatting() {
        let ts = "2026-10-27T08:00:00Z";
        let base = parse_rfc3339_ms(ts).unwrap();
        set_locale(Locale::En);
        assert_eq!(format_relative(ts, base + 2_000), "just now");
        assert_eq!(format_relative(ts, base + 180_000), "3m ago");
        assert_eq!(format_relative(ts, base - 7_200_000), "in 2h");
        set_locale(Locale::ZhCn);
        assert_eq!(format_relative(ts, base + 2_000), "刚刚");
        assert_eq!(format_relative(ts, base + 180_000), "3 分钟前");
    }
}
