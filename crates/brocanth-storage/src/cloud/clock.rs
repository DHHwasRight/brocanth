//! UTC times as the cloud APIs write them (`2026-12-02T10:00:00Z`), with no
//! date crate: an Azure SAS carries its expiry this way, and STS answers
//! the expiry of its credentials this way.

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970-01-01 UTC, now.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Seconds since 1970-01-01 UTC as `YYYY-MM-DDTHH:MM:SSZ`.
#[cfg_attr(not(feature = "azure"), allow(dead_code))]
pub(crate) fn rfc3339(at: u64) -> String {
    let (days, secs) = ((at / 86_400) as i64, at % 86_400);
    // Days to a civil date (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
}

/// `YYYY-MM-DDTHH:MM:SS`, with optional fractions, then `Z`, as seconds
/// since 1970-01-01 UTC. `None` for anything else.
pub(crate) fn parse_rfc3339(text: &str) -> Option<u64> {
    let text = text.trim().strip_suffix('Z')?;
    let (date, time) = text.split_once('T')?;
    let time = time.split('.').next()?;
    let num = |s: Option<&str>| s?.parse::<i64>().ok();
    let mut date = date.splitn(3, '-');
    let (y, m, d) = (num(date.next())?, num(date.next())?, num(date.next())?);
    let mut time = time.splitn(3, ':');
    let (h, min, s) = (num(time.next())?, num(time.next())?, num(time.next())?);
    if !(1..=12).contains(&m)
        || !(1..=31).contains(&d)
        || !(0..=23).contains(&h)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&s)
    {
        return None;
    }
    // Days from civil (H. Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + min * 60 + s).ok()
}

#[cfg(test)]
mod tests {
    use super::{parse_rfc3339, rfc3339};

    #[test]
    fn a_time_and_its_text_read_each_other() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(1_795_910_400 + 3_661), "2026-11-29T01:01:01Z");
        assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        for at in [0, 951_782_400, 1_795_910_400 + 3_661, 4_102_444_799] {
            assert_eq!(parse_rfc3339(&rfc3339(at)), Some(at));
        }
        assert_eq!(
            parse_rfc3339("2026-11-29T01:01:01.123Z"),
            Some(1_795_910_400 + 3_661)
        );
        assert_eq!(parse_rfc3339("2026-11-29T01:01:01"), None);
        assert_eq!(parse_rfc3339("2026-13-29T01:01:01Z"), None);
        assert_eq!(parse_rfc3339("soon"), None);
    }
}
