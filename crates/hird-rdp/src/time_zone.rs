//! Convert a viewer's civil time to the RDP Client Info packet's legacy time zone.
use chrono::{DateTime, Datelike, Days, Duration, Offset, TimeZone, Timelike, Utc};
use chrono_tz::{OffsetComponents, OffsetName, Tz, TzOffset};
use ironrdp_pdu::rdp::client_info::{
    DayOfWeek, DayOfWeekOccurrence, Month, OptionalSystemTime, SystemTime, TimezoneInfo,
};
use num_traits::FromPrimitive;

use crate::ViewerTimeZone;

pub(crate) fn rdp_time_zone(viewer: Option<&ViewerTimeZone>, now: DateTime<Utc>) -> TimezoneInfo {
    let Some(viewer) = viewer.filter(|v| (-14 * 60..=14 * 60).contains(&v.offset_minutes)) else {
        return TimezoneInfo::default();
    };
    let offset = i32::from(viewer.offset_minutes);
    let tz = viewer
        .iana
        .as_deref()
        .and_then(|name| name.parse::<Tz>().ok());
    if let Some(tz) = tz {
        let local = now.with_timezone(&tz);
        // The device may have overridden its zone's DST or have newer rules than the hub.
        if local.offset().fix().local_minus_utc() == offset * 60 {
            let year = local.year();
            if let Some(rules) = annual_rules(tz, year)
                && annual_rules(tz, year - 1).as_ref() == Some(&rules)
                && annual_rules(tz, year + 1).as_ref() == Some(&rules)
            {
                return rules;
            }
        }
    }
    let hours = offset.abs() / 60;
    let minutes = offset.abs() % 60;
    let sign = if offset < 0 { '-' } else { '+' };
    TimezoneInfo {
        bias: -offset,
        standard_name: format!("UTC{sign}{hours:02}:{minutes:02}"),
        ..TimezoneInfo::default()
    }
}

/// MS-RDPBCGR permits one recurring transition in each direction. Use only a stable pair
/// with the same base offset throughout the year. Other rules use the device's current offset.
fn annual_rules(tz: Tz, year: i32) -> Option<TimezoneInfo> {
    let start = Utc.with_ymd_and_hms(year, 1, 1, 0, 0, 0).single()?;
    let end = Utc.with_ymd_and_hms(year + 1, 1, 1, 0, 0, 0).single()?;
    let offset_at = |utc: DateTime<Utc>| tz.offset_from_utc_datetime(&utc.naive_utc());
    let mut before = offset_at(start);
    let base = before.base_utc_offset().num_seconds();
    let mut standard = None;
    let mut daylight = None;
    let mut day = start;
    // Scan the bundled IANA rules, then narrow each discontinuity to the transition second.
    while day < end {
        let next = day + Days::new(1);
        let after = offset_at(next);
        if after.fix() != before.fix() {
            if after.base_utc_offset().num_seconds() != base
                || after.dst_offset().is_zero() == before.dst_offset().is_zero()
            {
                return None;
            }
            let (mut lo, mut hi) = (day, next);
            while (hi - lo).num_seconds() > 1 {
                let mid = lo + Duration::seconds((hi - lo).num_seconds() / 2);
                if offset_at(mid).fix() == before.fix() {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let wall = hi.with_timezone(&before.fix());
            let transition = (transition_date(wall)?, after);
            let slot = if after.dst_offset().is_zero() {
                &mut standard
            } else {
                &mut daylight
            };
            if slot.replace(transition).is_some() {
                return None;
            }
        }
        day = next;
        before = after;
    }
    let (standard_date, standard_offset) = standard?;
    let (daylight_date, daylight_offset) = daylight?;
    let daylight_seconds = daylight_offset.dst_offset().num_seconds();
    if base % 60 != 0 || daylight_seconds % 60 != 0 {
        return None;
    }
    Some(TimezoneInfo {
        bias: i32::try_from(-base / 60).ok()?,
        standard_name: offset_name(standard_offset),
        standard_date: OptionalSystemTime(Some(standard_date)),
        standard_bias: 0,
        daylight_name: offset_name(daylight_offset),
        daylight_date: OptionalSystemTime(Some(daylight_date)),
        daylight_bias: i32::try_from(-daylight_seconds / 60).ok()?,
    })
}

fn offset_name(offset: TzOffset) -> String {
    offset.abbreviation().unwrap_or("Local").to_owned()
}

fn transition_date(wall: DateTime<chrono::FixedOffset>) -> Option<SystemTime> {
    let last = (wall + Days::new(7)).month() != wall.month();
    let week = if last { 5 } else { (wall.day() - 1) / 7 + 1 };
    Some(SystemTime {
        month: Month::from_u32(wall.month())?,
        day_of_week: DayOfWeek::from_u32(wall.weekday().num_days_from_sunday())?,
        day: DayOfWeekOccurrence::from_u32(week)?,
        hour: u16::try_from(wall.hour()).ok()?,
        minute: u16::try_from(wall.minute()).ok()?,
        second: u16::try_from(wall.second()).ok()?,
        milliseconds: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_core::{decode, encode_vec};

    fn zone(iana: &str, offset_minutes: i16, month: u32) -> TimezoneInfo {
        let viewer = ViewerTimeZone {
            iana: Some(iana.into()),
            offset_minutes,
        };
        let now = Utc.with_ymd_and_hms(2026, month, 15, 0, 0, 0).unwrap();
        rdp_time_zone(Some(&viewer), now)
    }

    #[test]
    fn sao_paulo_and_fractional_offsets_encode_with_rdp_bias_sign() {
        for (iana, offset) in [
            ("America/Sao_Paulo", -180),
            ("Asia/Kathmandu", 345),
            ("Unknown", 330),
        ] {
            let tz = zone(iana, offset, 12);
            let packet = encode_vec(&tz).unwrap();
            assert_eq!(packet.len(), 172);
            assert_eq!(
                i32::from_le_bytes(packet[..4].try_into().unwrap()),
                -i32::from(offset)
            );
            assert_eq!(&packet[68..84], &[0; 16]);
            assert_eq!(&packet[152..168], &[0; 16]);
        }
    }

    #[test]
    fn recurring_dst_uses_pre_transition_wall_clock_and_seasonal_bias() {
        let winter = zone("America/New_York", -300, 1);
        let summer = zone("America/New_York", -240, 7);
        assert_eq!(winter, summer);
        assert_eq!(
            (winter.bias, winter.standard_bias, winter.daylight_bias),
            (300, 0, -60)
        );
        let daylight = winter.daylight_date.0.as_ref().unwrap();
        assert_eq!(
            (
                daylight.month,
                daylight.day_of_week,
                daylight.day,
                daylight.hour
            ),
            (
                Month::March,
                DayOfWeek::Sunday,
                DayOfWeekOccurrence::Second,
                2
            )
        );
        let standard = winter.standard_date.0.as_ref().unwrap();
        assert_eq!(
            (standard.month, standard.day, standard.hour),
            (Month::November, DayOfWeekOccurrence::First, 2)
        );
        let packet = encode_vec(&winter).unwrap();
        assert_eq!(decode::<TimezoneInfo>(&packet).unwrap(), winter);

        let lord_howe = zone("Australia/Lord_Howe", 660, 1);
        assert_eq!((lord_howe.bias, lord_howe.daylight_bias), (-630, -30));
    }

    #[test]
    fn ambiguous_or_overridden_rules_keep_the_current_offset() {
        let overridden = zone("America/New_York", -300, 7);
        let morocco = zone("Africa/Casablanca", 60, 7);
        for tz in [overridden, morocco] {
            assert!(tz.standard_date.0.is_none() && tz.daylight_date.0.is_none());
        }
        assert_eq!(zone("Etc/UTC", i16::MAX, 7), TimezoneInfo::default());
        assert_eq!(rdp_time_zone(None, Utc::now()), TimezoneInfo::default());
    }
}
