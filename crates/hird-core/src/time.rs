//! Timestamps: the protocol carries RFC 3339 strings; view models need relative times.
//! Nothing here reads a clock — callers pass "now".

use hird_protocol::Timestamp;

#[inline]
fn digit2(b: &[u8], i: usize) -> Option<i64> {
    let a = b[i].wrapping_sub(b'0');
    let c = b[i + 1].wrapping_sub(b'0');
    if a < 10 && c < 10 {
        Some(i64::from(a) * 10 + i64::from(c))
    } else {
        None
    }
}

#[inline]
fn digit4(b: &[u8], i: usize) -> Option<i64> {
    Some(digit2(b, i)? * 100 + digit2(b, i + 2)?)
}

/// Seconds since the Unix epoch for an RFC 3339 timestamp (`2026-11-20T18:04:11Z`, optional
/// fraction, `Z` or `±hh:mm`). `None` when it cannot be read.
pub fn parse_rfc3339(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    if bytes[4] != b'-' || bytes[7] != b'-' || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':' || bytes[16] != b':'
    {
        return None;
    }
    let year = digit4(bytes, 0)?;
    let month = digit2(bytes, 5)?;
    let day = digit2(bytes, 8)?;
    let hour = digit2(bytes, 11)?;
    let minute = digit2(bytes, 14)?;
    let second = digit2(bytes, 17)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut idx = 19;
    if bytes.get(idx) == Some(&b'.') {
        idx += 1;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
    }
    let rest = &bytes[idx..];
    let offset = match rest {
        [b'Z'] | [b'z'] => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let oh = digit2(rest, 1)?;
            let om = digit2(rest, 4)?;
            let s = if *sign == b'+' { 1 } else { -1 };
            s * (oh * 3600 + om * 60)
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// Seconds since the epoch of a protocol timestamp.
pub fn secs(ts: &Timestamp) -> Option<i64> {
    parse_rfc3339(ts.as_str())
}

/// Formats seconds since the epoch as RFC 3339 in UTC.
pub fn format_rfc3339(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// A timestamp `secs` after the epoch.
pub fn timestamp(secs: i64) -> Timestamp {
    Timestamp::new(format_rfc3339(secs))
}

/// "HH:MM" in UTC. For anything shown to the user use [`clock_in`] with the host's zone.
pub fn clock(secs: i64) -> String {
    let rem = secs.rem_euclid(86_400);
    format!("{:02}:{:02}", rem / 3600, (rem % 3600) / 60)
}

fn push_u64_unit(mut n: u64, unit: u8) -> String {
    let mut buf = [0u8; 21];
    let mut pos = buf.len() - 1;
    buf[pos] = unit;
    if n == 0 {
        pos -= 1;
        buf[pos] = b'0';
    } else {
        while n > 0 {
            pos -= 1;
            buf[pos] = b'0' + (n % 10) as u8;
            n /= 10;
        }
    }
    // SAFETY: `buf[pos..]` contains only ASCII digits and `unit` (`'m'`, `'h'`, `'d'`).
    String::from_utf8(buf[pos..].to_vec()).unwrap_or_default()
}

/// A compact age for a list row: "now", "41m", "2h", "3d".
pub fn short_age(seconds: i64) -> String {
    let s = seconds.max(0).cast_unsigned();
    if s < 60 {
        "now".to_owned()
    } else if s < 3600 {
        push_u64_unit(s / 60, b'm')
    } else if s < 86_400 {
        push_u64_unit(s / 3600, b'h')
    } else {
        push_u64_unit(s / 86_400, b'd')
    }
}

/// A precise duration: "12s", "41m", "3h", "2h 05m", "2d 4h".
pub fn duration(seconds: i64) -> String {
    let s = seconds.max(0);
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else if s < 86_400 {
        let (h, m) = (s / 3600, (s % 3600) / 60);
        if m == 0 { format!("{h}h") } else { format!("{h}h {m:02}m") }
    } else {
        let (d, h) = (s / 86_400, (s % 86_400) / 3600);
        if h == 0 { format!("{d}d") } else { format!("{d}d {h}h") }
    }
}

/// "12s ago", "1m ago", "3h 12m ago"; `None` when the timestamp cannot be read.
pub fn ago(now: i64, ts: &Timestamp) -> Option<String> {
    Some(format!("{} ago", duration(now - secs(ts)?)))
}

// Howard Hinnant's civil-date algorithms.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats() {
        let t = parse_rfc3339("2026-11-20T18:04:11Z").unwrap();
        assert_eq!(format_rfc3339(t), "2026-11-20T18:04:11Z");
        assert_eq!(parse_rfc3339("2026-11-20T19:04:11+01:00"), Some(t));
        assert_eq!(parse_rfc3339("2026-11-20T18:04:11.123Z"), Some(t));
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("garbage"), None);
        assert_eq!(clock(t), "18:04");
    }

    #[test]
    fn a_named_zone_applies_offsets_at_the_timestamp_not_at_render_time() {
        let zone = Zone::named("America/New_York").unwrap();
        let winter = parse_rfc3339("2026-01-01T12:00:00Z").unwrap();
        let summer = parse_rfc3339("2026-07-01T12:00:00Z").unwrap();
        assert_eq!(clock_in(winter, zone), "07:00");
        assert_eq!(clock_in(summer, zone), "08:00");
        assert_eq!(from_local(2026, 7, 1, 8, 0, zone), summer);
        assert!(Zone::named("not/a/zone").is_none());
    }

    #[test]
    fn durations_read_like_the_brief() {
        assert_eq!(duration(12), "12s");
        assert_eq!(duration(41 * 60), "41m");
        assert_eq!(duration(2 * 3600 + 5 * 60), "2h 05m");
        assert_eq!(duration(3 * 3600), "3h");
        assert_eq!(short_age(2 * 3600 + 100), "2h");
        assert_eq!(short_age(5), "now");
    }
}

/// User-facing time zone: a hub-selected IANA zone (with civil-time transitions) or a fixed
/// offset for legacy/disconnected windows. The target's clock is not consulted. On the wire
/// and on disk a time is an absolute instant; the window passes its zone in alongside now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Zone {
    /// Seconds east of UTC.
    pub offset: i32,
    named: Option<chrono_tz::Tz>,
}

impl Zone {
    /// UTC.
    pub const UTC: Zone = Zone { offset: 0, named: None };

    /// A zone `offset` seconds east of UTC.
    pub fn new(offset: i32) -> Self {
        Self { offset, named: None }
    }

    pub fn named(id: &str) -> Option<Self> {
        Some(Self { offset: 0, named: Some(id.parse().ok()?) })
    }

    fn local(self, secs: i64) -> i64 {
        use chrono::{Offset, TimeZone};
        let offset = self.named.and_then(|zone| zone.timestamp_opt(secs, 0).single())
            .map_or(self.offset, |dt| dt.offset().fix().local_minus_utc());
        secs + i64::from(offset)
    }
}

/// A moment in local time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Local {
    /// Year.
    pub year: i64,
    /// Month, 1–12.
    pub month: u32,
    /// Day of the month, 1–31.
    pub day: u32,
    /// Hour, 0–23.
    pub hour: u32,
    /// Minute.
    pub minute: u32,
    /// Day of the week, 0 = Monday.
    pub weekday: u32,
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "calendar fields are small and non-negative")]
/// A moment's local calendar fields.
pub fn local(secs: i64, zone: Zone) -> Local {
    let l = zone.local(secs);
    let days = l.div_euclid(86_400);
    let rem = l.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    // 1970-01-01 was a Thursday (3 with Monday = 0).
    let weekday = (days + 3).rem_euclid(7) as u32;
    Local { year: y, month: m as u32, day: d as u32, hour: (rem / 3600) as u32, minute: ((rem % 3600) / 60) as u32, weekday }
}

/// The instant of a local date and time of day in `zone`.
pub fn from_local(year: i64, month: u32, day: u32, hour: u32, minute: u32, zone: Zone) -> i64 {
    if let Some(tz) = zone.named {
        use chrono::TimeZone;
        if let Ok(year) = i32::try_from(year) {
            if let Some(local) = chrono::NaiveDate::from_ymd_opt(year, month, day).and_then(|d| d.and_hms_opt(hour,minute,0)) {
                // Repeated clock time: choose the earlier instant. A skipped time advances to
                // the first valid minute, rather than unexpectedly scheduling in the past.
                for step in 0..=180 {
                    if let Some(t) = tz.from_local_datetime(&(local + chrono::Duration::minutes(step))).earliest() {
                        return t.timestamp();
                    }
                }
            }
        }
    }
    let days = days_from_civil(year, i64::from(month), i64::from(day));
    days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 - i64::from(zone.offset)
}

/// Days in a month.
pub fn days_in_month(year: i64, month: u32) -> u32 {
    let (ny, nm) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    u32::try_from(days_from_civil(ny, i64::from(nm), 1) - days_from_civil(year, i64::from(month), 1)).unwrap_or(30)
}

/// The weekday (0 = Monday) of the first of a month.
pub fn first_weekday(year: i64, month: u32) -> u32 {
    u32::try_from((days_from_civil(year, i64::from(month), 1) + 3).rem_euclid(7)).unwrap_or(0)
}

/// "14:30" in local time.
pub fn clock_in(secs: i64, zone: Zone) -> String {
    let l = local(secs, zone);
    format!("{:02}:{:02}", l.hour, l.minute)
}

/// "2026-11-20" in local time.
pub fn date_in(secs: i64, zone: Zone) -> String {
    let l = local(secs, zone);
    format!("{:04}-{:02}-{:02}", l.year, l.month, l.day)
}

/// "Sat 21 Nov, 14:30" in local time (the mute dialog's resulting moment).
pub fn moment_in(secs: i64, zone: Zone) -> String {
    let l = local(secs, zone);
    format!("{} {} {}, {:02}:{:02}", WEEKDAYS[l.weekday as usize], l.day, MONTHS[(l.month - 1) as usize], l.hour, l.minute)
}

/// "November 2026" (the date picker's heading).
pub fn month_title(year: i64, month: u32) -> String {
    const FULL: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    format!("{} {year}", FULL[(month.clamp(1, 12) - 1) as usize])
}

/// When a timed mute ends, as the Muted section shows it: "until 14:30" today, "until Sat"
/// within the coming week, "until 3 Dec" otherwise ("until 3 Dec 2027" in another year).
pub fn until_label(now: i64, until: i64, zone: Zone) -> String {
    let (n, u) = (local(now, zone), local(until, zone));
    let day = |s: i64| zone.local(s).div_euclid(86_400);
    let ahead = day(until) - day(now);
    if ahead == 0 {
        format!("until {:02}:{:02}", u.hour, u.minute)
    } else if (1..7).contains(&ahead) {
        format!("until {}", WEEKDAYS[u.weekday as usize])
    } else if u.year == n.year {
        format!("until {} {}", u.day, MONTHS[(u.month - 1) as usize])
    } else {
        format!("until {} {} {}", u.day, MONTHS[(u.month - 1) as usize], u.year)
    }
}

/// A message's time, shown under it on hover (D154): "22:15" today, "25 Oct, 22:15" this
/// year, "25 Oct 2025, 22:15" before — in local time, the way the rest of the window writes
/// dates (24-hour clock, day before month).
pub fn message_time(now: i64, at: i64, zone: Zone) -> String {
    let (n, a) = (local(now, zone), local(at, zone));
    let day = |s: i64| zone.local(s).div_euclid(86_400);
    let month = MONTHS[(a.month.clamp(1, 12) - 1) as usize];
    if day(at) == day(now) {
        format!("{:02}:{:02}", a.hour, a.minute)
    } else if a.year == n.year {
        format!("{} {month}, {:02}:{:02}", a.day, a.hour, a.minute)
    } else {
        format!("{} {month} {}, {:02}:{:02}", a.day, a.year, a.hour, a.minute)
    }
}

#[cfg(test)]
mod message_time_tests {
    use super::*;

    #[test]
    fn today_this_year_and_older() {
        let utc = Zone::UTC;
        let now = parse_rfc3339("2026-11-22T15:00:00Z").unwrap();
        assert_eq!(message_time(now, parse_rfc3339("2026-11-22T08:05:00Z").unwrap(), utc), "08:05");
        assert_eq!(message_time(now, parse_rfc3339("2026-10-25T22:15:00Z").unwrap(), utc), "25 Oct, 22:15");
        assert_eq!(message_time(now, parse_rfc3339("2025-10-25T22:15:00Z").unwrap(), utc), "25 Oct 2025, 22:15");
        // "Today" is the host's day: 01:30 UTC on the 23rd is still the 22nd in São Paulo.
        let sp = Zone::new(-3 * 3600);
        let late = parse_rfc3339("2026-11-23T01:30:00Z").unwrap();
        assert_eq!(message_time(late, parse_rfc3339("2026-11-22T12:00:00Z").unwrap(), sp), "09:00");
        assert_eq!(message_time(late, parse_rfc3339("2026-11-22T12:00:00Z").unwrap(), utc), "22 Nov, 12:00");
        // The new year in Tokyo comes first.
        let tokyo = Zone::new(9 * 3600);
        let ny = parse_rfc3339("2026-12-31T16:00:00Z").unwrap();
        assert_eq!(message_time(ny, parse_rfc3339("2026-12-31T10:00:00Z").unwrap(), tokyo), "31 Dec 2026, 19:00");
    }
}

#[cfg(test)]
mod zone_tests {
    use super::*;

    #[test]
    fn the_same_instant_reads_differently_in_two_zones() {
        // 2026-11-20 23:30 UTC.
        let t = parse_rfc3339("2026-11-20T23:30:00Z").unwrap();
        let london = Zone::UTC;
        let sao_paulo = Zone::new(-3 * 3600);
        let tokyo = Zone::new(9 * 3600);
        assert_eq!(clock_in(t, london), "23:30");
        assert_eq!(clock_in(t, sao_paulo), "20:30");
        assert_eq!(clock_in(t, tokyo), "08:30");
        assert_eq!(date_in(t, london), "2026-11-20");
        assert_eq!(date_in(t, tokyo), "2026-11-21", "across the day boundary");
        assert_eq!(moment_in(t, tokyo), "Sat 21 Nov, 08:30");
        assert_eq!(moment_in(t, sao_paulo), "Fri 20 Nov, 20:30");
    }

    #[test]
    fn local_dates_round_trip_through_a_non_utc_offset() {
        for zone in [Zone::new(-3 * 3600), Zone::new(5 * 3600 + 1800), Zone::new(14 * 3600), Zone::new(-11 * 3600)] {
            for (y, m, d, h, mi) in [(2026, 11, 21, 0, 15), (2026, 12, 31, 23, 59), (2027, 1, 1, 0, 0), (2028, 2, 29, 12, 0)] {
                let t = from_local(y, m, d, h, mi, zone);
                let l = local(t, zone);
                assert_eq!((l.year, l.month, l.day, l.hour, l.minute), (y, m, d, h, mi), "{zone:?}");
            }
        }
    }

    #[test]
    fn until_labels() {
        let zone = Zone::new(-3 * 3600);
        // Now: Fri 20 Nov 2026, 11:00 local (14:00 UTC).
        let now = from_local(2026, 11, 20, 11, 0, zone);
        let cases = [
            (from_local(2026, 11, 20, 14, 30, zone), "until 14:30"),
            (from_local(2026, 11, 21, 9, 0, zone), "until Sat"),
            (from_local(2026, 11, 26, 9, 0, zone), "until Thu"),
            (from_local(2026, 12, 3, 9, 0, zone), "until 3 Dec"),
            (from_local(2027, 1, 4, 9, 0, zone), "until 4 Jan 2027"),
        ];
        for (u, want) in cases {
            assert_eq!(until_label(now, u, zone), want);
        }
        // Late in the local evening: UTC is already tomorrow, but locally it is still today.
        let late_now = from_local(2026, 11, 20, 21, 0, zone);
        assert_eq!(until_label(late_now, from_local(2026, 11, 20, 23, 30, zone), zone), "until 23:30");
    }

    #[test]
    fn month_grid_facts() {
        assert_eq!(days_in_month(2026, 11), 30);
        assert_eq!(days_in_month(2028, 2), 29);
        assert_eq!(first_weekday(2026, 11), 6, "1 Nov 2026 is a Sunday");
        assert_eq!(month_title(2026, 11), "November 2026");
    }
}
