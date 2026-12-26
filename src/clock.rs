//! Local dates and times for the log, the status window and search results.

use std::time::{SystemTime, UNIX_EPOCH};

/// Year, month, day, hour, minute and second.
type Parts = [u16; 6];

/// Seconds since 1970 in this PC's time zone, with the daylight saving rules of that date.
#[cfg(windows)]
fn local(secs: i64) -> Option<Parts> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // A FILETIME counts 100 ns steps from 1601.
    let ticks = secs.checked_add(11_644_473_600)?.checked_mul(10_000_000).filter(|t| *t >= 0)?;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let mut utc = SYSTEMTIME::default();
    let mut t = SYSTEMTIME::default();
    // SAFETY: every pointer is to a live local, and null means the current time zone.
    let ok = unsafe { FileTimeToSystemTime(&file, &mut utc) != 0 && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut t) != 0 };
    ok.then_some([t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond])
}

/// UTC: only the tests run anywhere but Windows.
#[cfg(not(windows))]
fn local(secs: i64) -> Option<Parts> {
    let (days, secs) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Years start in March here, so a leap day comes last.
    let z = days.checked_add(719_468)?;
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = u16::try_from(yoe + z.div_euclid(146_097) * 400 + i64::from(month <= 2)).ok()?;
    let day = doy - (153 * mp + 2) / 5 + 1;
    Some([year, month as u16, day as u16, (secs / 3_600) as u16, (secs / 60 % 60) as u16, (secs % 60) as u16])
}

fn now() -> Parts {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    local(secs).unwrap_or_default()
}

/// `yyyy-MM-dd` for seconds since 1970, or None for a date no calendar has.
pub fn date(secs: i64) -> Option<String> {
    local(secs).map(|[y, m, d, ..]| format!("{y:04}-{m:02}-{d:02}"))
}

/// `yyyy-MM-dd HH:mm:ss`, now.
pub fn stamp() -> String {
    let [y, m, d, h, min, s] = now();
    format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02}")
}

/// The `HH:mm` by which `t` has come: any seconds round up.
pub fn minute(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let [.., h, min, _] = local(secs + 59).unwrap_or_default();
    format!("{h:02}:{min:02}")
}

/// `HH:mm:ss`, now.
#[cfg_attr(not(windows), allow(dead_code))] // the status window
pub fn time() -> String {
    let [.., h, min, s] = now();
    format!("{h:02}:{min:02}:{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_right_around_leap_days_and_new_year() {
        // Noon UTC, so the date is the same from UTC-11 to UTC+11.
        for (secs, expected) in [
            (43_200, "1970-01-01"),
            (951_825_600, "2000-02-29"),
            (1_078_056_000, "2004-02-29"),
            (1_766_664_000, "2025-12-25"),
            (1_798_718_400, "2026-12-31"),
            (4_107_585_600, "2100-03-01"),
        ] {
            assert_eq!(date(secs).as_deref(), Some(expected));
        }
        assert_eq!(date(i64::MAX), None);
    }

    #[test]
    fn stamps_have_a_fixed_shape() {
        let shape = |s: String| s.chars().map(|c| if c.is_ascii_digit() { '0' } else { c }).collect::<String>();
        assert_eq!(shape(stamp()), "0000-00-00 00:00:00");
        assert_eq!(shape(time()), "00:00:00");
        assert_eq!(shape(minute(SystemTime::now())), "00:00");
    }

    #[test]
    fn a_minute_is_never_too_early() {
        // Every time zone is a whole number of minutes from UTC, so the minutes tell.
        let at = |secs| minute(UNIX_EPOCH + std::time::Duration::from_secs(secs))[3..].parse::<u64>().unwrap() % 15;
        assert_eq!([at(1_766_664_000), at(1_766_664_001), at(1_766_664_059), at(1_766_664_060)], [0, 1, 1, 1]);
    }
}
