//! Shared daily quiet period editor: display in 24-hour civil time of the hub.
use hird_protocol::AgentCallQuietPeriod;

pub fn format_minute(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

pub fn parse_minute(text: &str) -> Option<u16> {
    let (hour, minute) = text.trim().split_once(':')?;
    let (hour, minute): (u16, u16) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then(|| hour * 60 + minute)
}

pub fn period(start: &str, end: &str) -> Result<AgentCallQuietPeriod, String> {
    let p = AgentCallQuietPeriod {
        start_minute: parse_minute(start).ok_or("Enter a start time in HH:MM format.")?,
        end_minute: parse_minute(end).ok_or("Enter an end time in HH:MM format.")?,
    };
    if !p.valid() {
        return Err("Start and end must be different.".into());
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn daily_ranges_cover_midnight_and_multiple_distinct_periods() {
        let overnight = period("20:00", "06:00").unwrap();
        let lunch = period("12:00", "13:00").unwrap();
        for (hour, expected) in [
            (0, true),
            (5, true),
            (6, false),
            (11, false),
            (12, true),
            (13, false),
            (19, false),
            (20, true),
            (23, true),
        ] {
            assert_eq!(
                [overnight, lunch].iter().any(|p| p.contains(hour * 60)),
                expected
            );
        }
        assert!(period("25:00", "06:00").is_err());
        assert!(period("12:00", "12:00").is_err());
        assert_eq!(format_minute(45), "00:45");
    }
}

pub fn schedule_ready(hub: &crate::state::HubState) -> bool {
    hub.attached && !hub.reconnecting && hub.effective_time_zone.is_some()
}

pub const LIMIT: usize = 32;
pub const DEFAULT_PERIOD: AgentCallQuietPeriod = AgentCallQuietPeriod {
    start_minute: 22 * 60,
    end_minute: 7 * 60,
};
pub const QUIET_HELP: &str = "Agent calls won’t ring during these daily periods. All times use the hub time zone. An end time earlier than the start runs overnight.";

pub fn change_period(
    current: &[AgentCallQuietPeriod],
    edit: Option<(usize, AgentCallQuietPeriod)>,
    replacement: Option<AgentCallQuietPeriod>,
) -> Result<Vec<AgentCallQuietPeriod>, String> {
    let mut next = current.to_vec();
    if let Some((index, original)) = edit {
        if current.get(index) != Some(&original) {
            return Err("This period changed. Review the current schedule and try again.".into());
        }
        if let Some(replacement) = replacement {
            next[index] = replacement;
        } else {
            next.remove(index);
        }
    } else if let Some(replacement) = replacement {
        next.push(replacement);
    } else {
        return Err("Choose a period to remove.".into());
    }
    let distinct: std::collections::HashSet<_> = next.iter().collect();
    if distinct.len() != next.len() {
        return Err("This period already exists.".into());
    }
    if next.len() > LIMIT {
        return Err(format!("Use at most {LIMIT} quiet periods."));
    }
    Ok(next)
}

use chrono::{DateTime, Offset, Utc};
use chrono_tz::{TZ_VARIANTS, Tz};

#[derive(Debug)]
pub struct TimeZoneChoice {
    pub id: &'static str,
    pub label: String,
}

fn zone_name(id: &str) -> String {
    // IANA names use underscores for spaces and nested regions such as
    // America/Argentina/Buenos_Aires. Lead with the city rather than the region.
    let mut parts = id.rsplit('/');
    let mut name = parts.next().unwrap_or(id).replace('_', " ");
    let regions: Vec<_> = parts.collect();
    if !regions.is_empty() {
        name.push_str(" · ");
        name.push_str(&regions.join(" / ").replace('_', " "));
    }
    name
}

fn catalog(at: DateTime<Utc>, configured: Option<Tz>) -> Vec<TimeZoneChoice> {
    let mut zones: Vec<_> = TZ_VARIANTS
        .iter()
        .copied()
        .filter_map(|zone| {
            let id = zone.name();
            // Leave legacy non-geographical abbreviations out of the picker, but
            // keep a configured alias readable even if it is not in the list.
            if id != "UTC"
                && Some(zone) != configured
                && !matches!(
                    id.split('/').next(),
                    Some(
                        "Africa"
                            | "America"
                            | "Antarctica"
                            | "Arctic"
                            | "Asia"
                            | "Atlantic"
                            | "Australia"
                            | "Europe"
                            | "Indian"
                            | "Pacific"
                    )
                )
            {
                return None;
            }
            Some((
                at.with_timezone(&zone).offset().fix().local_minus_utc(),
                zone_name(id),
                id,
            ))
        })
        .collect();
    zones.sort_unstable();
    zones
        .into_iter()
        .map(|(offset, name, id)| TimeZoneChoice {
            id,
            label: offset_label(offset, &name),
        })
        .collect()
}

fn offset_label(offset: i32, name: &str) -> String {
    let sign = if offset < 0 { '−' } else { '+' };
    let minutes = offset.unsigned_abs() / 60;
    format!("UTC{sign}{:02}:{:02}  {name}", minutes / 60, minutes % 60)
}

fn utc_now() -> DateTime<Utc> {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    DateTime::from_timestamp(seconds, 0).unwrap_or(DateTime::UNIX_EPOCH)
}

/// Leave ordering and DST calculation to one shared catalog on both surfaces.
pub fn time_zones(configured: &str) -> std::rc::Rc<[TimeZoneChoice]> {
    type Cached = Option<(i64, Option<Tz>, std::rc::Rc<[TimeZoneChoice]>)>;
    thread_local! {
        static CACHE: std::cell::RefCell<Cached> = const { std::cell::RefCell::new(None) };
    }
    let now = utc_now();
    let minute = now.timestamp() / 60;
    let configured = configured.parse::<Tz>().ok();
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((key, zone, zones)) = &*cache
            && *key == minute
            && *zone == configured
        {
            return zones.clone();
        }
        let zones: std::rc::Rc<[_]> = catalog(now, configured).into();
        *cache = Some((minute, configured, zones.clone()));
        zones
    })
}

pub fn time_zone_label(id: &str) -> String {
    let name = zone_name(id);
    match id.parse::<Tz>() {
        Ok(zone) => offset_label(
            utc_now()
                .with_timezone(&zone)
                .offset()
                .fix()
                .local_minus_utc(),
            &name,
        ),
        Err(_) => name,
    }
}

pub fn system_label(effective: Option<&str>) -> String {
    effective.map_or_else(
        || "Use hub system time zone".into(),
        |id| format!("Use hub system time zone ({})", zone_name(id)),
    )
}

pub fn valid_time_zone(id: &str) -> bool {
    id.is_empty() || id.parse::<Tz>().is_ok()
}

#[cfg(test)]
mod ui_tests {
    use super::*;

    #[test]
    fn labels_and_order_reflect_seasonal_offsets() {
        let zones = |date| catalog(DateTime::parse_from_rfc3339(date).unwrap().to_utc(), None);
        let winter = zones("2026-01-10T00:00:00Z");
        let summer = zones("2026-07-10T00:00:00Z");
        let london =
            |zones: &[TimeZoneChoice]| zones.iter().position(|z| z.id == "Europe/London").unwrap();
        assert_eq!(winter[london(&winter)].label, "UTC+00:00  London · Europe");
        assert_eq!(summer[london(&summer)].label, "UTC+01:00  London · Europe");
        let index = |id| summer.iter().position(|z| z.id == id).unwrap();
        assert!(index("America/New_York") < london(&summer));
        assert!(london(&summer) < index("Asia/Kathmandu"));
        assert!(
            summer[index("Asia/Kathmandu")]
                .label
                .starts_with("UTC+05:45")
        );
        assert!(
            index("Africa/Algiers") < london(&summer),
            "sort same offset by name"
        );
    }

    #[test]
    fn editor_preserves_other_periods_and_checks_stale_and_duplicate_edits() {
        let overnight = DEFAULT_PERIOD;
        let lunch = period("12:00", "13:00").unwrap();
        let original = [overnight];
        let both = change_period(&original, None, Some(lunch)).unwrap();
        assert_eq!(both, [overnight, lunch]);
        assert!(change_period(&both, None, Some(lunch)).is_err());
        assert!(change_period(&both, Some((0, lunch)), None).is_err());
        let shifted = period("21:30", "07:00").unwrap();
        assert_eq!(
            change_period(&both, Some((0, overnight)), Some(shifted)).unwrap(),
            [shifted, lunch]
        );
        assert_eq!(
            change_period(&both, Some((0, overnight)), None).unwrap(),
            [lunch]
        );
    }
}

/// Choices for how long an agent call rings (minutes). The hub accepts 1 minute to 1 hour.
pub const RING_MINUTES: &[u32] = &[1, 2, 5, 10, 15, 20, 30, 45, 60];

/// The choice closest to a stored ring time, so a hand-edited value still shows one.
pub fn ring_minutes(secs: u32) -> u32 {
    let m = secs.clamp(60, 3600) / 60;
    RING_MINUTES.iter().copied().min_by_key(|c| c.abs_diff(m)).unwrap_or(15)
}

pub fn ring_label(minutes: u32) -> String {
    match minutes {
        1 => "1 minute".into(),
        60 => "1 hour".into(),
        m => format!("{m} minutes"),
    }
}

#[cfg(test)]
mod ring_tests {
    use super::*;

    #[test]
    fn ring_minutes_snaps_to_a_choice() {
        assert_eq!(ring_minutes(900), 15);
        assert_eq!(ring_minutes(10), 1);
        assert_eq!(ring_minutes(99_999), 60);
        assert_eq!(ring_minutes(1000), 15);
        assert_eq!(ring_label(60), "1 hour");
    }
}
