//! The agent's `time` tool: the local date and time, the time zone and a few related facts, so a model
//! that has no clock can answer questions about "now".
use time::{OffsetDateTime, UtcOffset};

/// Name of the time zone as the system calls it (best effort).
fn zone_name() -> Option<String> {
    #[cfg(windows)]
    let out = std::process::Command::new("tzutil").arg("/g").output().ok()?;
    #[cfg(not(windows))]
    let out = std::process::Command::new("date").arg("+%Z").output().ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// The local time. `OffsetDateTime::now_local` refuses on Unix once other threads exist, so the offset is
/// then asked from `date`.
fn local_now() -> OffsetDateTime {
    let utc = OffsetDateTime::now_utc();
    if let Ok(local) = OffsetDateTime::now_local() {
        return local;
    }
    #[cfg(not(windows))]
    if let Ok(out) = std::process::Command::new("date").arg("+%z").output() {
        let z = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if z.len() == 5 {
            let sign = if z.starts_with('-') { -1 } else { 1 };
            if let (Ok(h), Ok(m)) = (z[1..3].parse::<i8>(), z[3..5].parse::<i8>()) {
                if let Ok(offset) = UtcOffset::from_hms(sign * h, sign * m, 0) {
                    return utc.to_offset(offset);
                }
            }
        }
    }
    utc
}

fn offset_text(o: UtcOffset) -> String {
    let (h, m, _) = o.as_hms();
    let sign = if o.is_negative() { '-' } else { '+' };
    format!("UTC{sign}{:02}:{:02}", h.abs(), m.abs())
}

/// The report for `local` (and the name of its zone, when known).
pub fn format_report(local: OffsetDateTime, zone: Option<&str>) -> String {
    let utc = local.to_offset(UtcOffset::UTC);
    let zone = match zone {
        Some(z) => format!("{z} ({})", offset_text(local.offset())),
        None => offset_text(local.offset()),
    };
    format!(
        "Local date: {:04}-{:02}-{:02} ({})\nLocal time: {:02}:{:02}:{:02}\nTime zone: {zone}\nUTC: {:04}-{:02}-{:02} {:02}:{:02}:{:02}\nUnix time: {}\nDay of the year: {}, ISO week {}",
        local.year(),
        u8::from(local.month()),
        local.day(),
        local.weekday(),
        local.hour(),
        local.minute(),
        local.second(),
        utc.year(),
        u8::from(utc.month()),
        utc.day(),
        utc.hour(),
        utc.minute(),
        utc.second(),
        local.unix_timestamp(),
        local.ordinal(),
        local.iso_week(),
    )
}

/// The report for the moment of the call.
pub fn time_report() -> String {
    format_report(local_now(), zone_name().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn the_report_lists_local_and_utc_time() {
        let local = datetime!(2026-11-27 10:42:07 +01:00);
        let r = format_report(local, Some("W. Europe Standard Time"));
        assert!(r.contains("Local date: 2026-11-27 (Friday)"), "{r}");
        assert!(r.contains("Local time: 10:42:07"), "{r}");
        assert!(r.contains("Time zone: W. Europe Standard Time (UTC+01:00)"), "{r}");
        assert!(r.contains("UTC: 2026-11-27 09:42:07"), "{r}");
        assert!(r.contains("Unix time: 1795772527"), "{r}");
        assert!(r.contains("Day of the year: 331, ISO week 48"), "{r}");
        let west = format_report(datetime!(2026-01-02 23:30:00 -05:30), None);
        assert!(west.contains("Time zone: UTC-05:30") && west.contains("UTC: 2026-01-03 05:00:00"), "{west}");
    }

    #[test]
    fn the_live_report_has_every_line() {
        let r = time_report();
        for key in ["Local date:", "Local time:", "Time zone:", "UTC:", "Unix time:", "Day of the year:"] {
            assert!(r.contains(key), "{key} missing in {r}");
        }
    }
}
