//! Local time, without a big library for it.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Time { pub year: i32, pub month: i32, pub day: i32, pub hour: i32, pub minute: i32, pub second: i32 }

pub fn seconds() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn local(at: i64) -> Time {
    // SAFETY: both pointers are to values on this stack, and only the one to `t` is written to.
    let t = unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        #[cfg(unix)]
        libc::localtime_r(&(at as libc::time_t), &mut t);
        #[cfg(windows)]
        libc::localtime_s(&mut t, &(at as libc::time_t));
        t
    };
    Time { year: t.tm_year + 1900, month: t.tm_mon + 1, day: t.tm_mday, hour: t.tm_hour, minute: t.tm_min, second: t.tm_sec }
}

#[cfg(windows)]
unsafe extern "C" { fn _mktime64(t: *mut libc::tm) -> i64; }

/// The moment of a local date and time. Days beyond the month lead into the next one.
pub fn moment(year: i32, month: i32, day: i32, hour: i32, minute: i32) -> i64 {
    // SAFETY: all fields of tm are plain numbers, for which zero is fine, and mktime only touches this one value.
    unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        (t.tm_year, t.tm_mon, t.tm_mday, t.tm_hour, t.tm_min, t.tm_isdst) = (year - 1900, month - 1, day, hour, minute, -1);
        #[cfg(windows)]
        use _mktime64 as mktime;
        #[cfg(unix)]
        use libc::mktime;
        mktime(&mut t) as i64
    }
}

/// 0 is Sunday.
pub fn weekday(at: i64) -> i32 {
    let t = local(at);
    // The first day of 1970 was a Thursday.
    (days(t.year, t.month, t.day) + 4).rem_euclid(7) as i32
}

/// Days since the beginning of 1970.
fn days(year: i32, month: i32, day: i32) -> i64 {
    // The year begins in March here, so that the odd day of February is its last.
    let (y, m) = if month > 2 { (i64::from(year), i64::from(month) - 3) } else { (i64::from(year) - 1, i64::from(month) + 9) };
    let era = y.div_euclid(400);
    let (of_era, of_year) = (y.rem_euclid(400), (153 * m + 2) / 5 + i64::from(day) - 1);
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

pub fn now() -> Time { local(seconds()) }

/// "2026-12-27 21:15"
pub fn short(at: i64) -> String {
    let t = local(at);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute)
}

/// "1:02:03" or "02:03"
pub fn span(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_of_the_week() {
        assert_eq!([days(1970, 1, 1), days(2000, 3, 1), days(1969, 12, 31)], [0, 11_017, -1]);
        // 27 December 2026 is a Sunday, and 29 February 2024 was a Thursday.
        assert_eq!([(2026, 12, 27), (2024, 2, 29)].map(|(y, m, d)| weekday(moment(y, m, d, 0, 5))), [0, 4]);
    }
}
