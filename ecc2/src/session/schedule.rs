use anyhow::{Context, Result};
use jiff::{
    civil::{Date, DateTime},
    tz::{Offset, TimeZone},
};
use jiff_cron::{Schedule, TimeUnitSpec};

use crate::timestamp::UtcTimestamp;

pub(crate) fn parse_cron_schedule(expr: &str) -> Result<Schedule> {
    let trimmed = expr.trim();
    let normalized = match trimmed.split_whitespace().count() {
        5 => format!("0 {trimmed}"),
        6 | 7 => trimmed.to_string(),
        fields => {
            anyhow::bail!(
                "invalid cron expression `{trimmed}`: expected 5, 6, or 7 fields but found {fields}"
            )
        }
    };
    normalized
        .parse::<Schedule>()
        .or_else(|_| parse_with_legacy_steps(&normalized))
        .with_context(|| format!("invalid cron expression `{trimmed}`"))
}

// The former parser accepted steps larger than the field (e.g. */60 in minutes).
// Such a step selects just the first ordinal. Validate the entire base range
// with a unit step before reducing it, so malformed endpoints still fail.
fn parse_with_legacy_steps(expr: &str) -> Result<Schedule> {
    const BOUNDS: [(u32, u32); 7] = [
        (0, 59),
        (0, 59),
        (0, 23),
        (1, 31),
        (1, 12),
        (1, 7),
        (1970, 2100),
    ];
    let mut validation = Vec::new();
    let mut reduced = Vec::new();
    for (field, (min, max)) in expr.split_whitespace().zip(BOUNDS) {
        let mut ranges = Vec::new();
        let mut points = Vec::new();
        for part in field.split(',') {
            if let Some((range, step)) = part.split_once('/') {
                if step.bytes().all(|b| b.is_ascii_digit()) && step.parse::<u32>()? > max {
                    ranges.push(format!("{range}/1"));
                    let first = range.split('-').next().unwrap_or_default();
                    points.push(match first {
                        "*" | "?" => min.to_string(),
                        _ => first.to_owned(),
                    });
                    continue;
                }
            }
            ranges.push(part.to_owned());
            points.push(part.to_owned());
        }
        validation.push(ranges.join(","));
        reduced.push(points.join(","));
    }
    validation.join(" ").parse::<Schedule>()?;
    Ok(reduced.join(" ").parse()?)
}

pub(super) fn next_schedule_run_at(expr: &str, after: UtcTimestamp) -> Result<UtcTimestamp> {
    let schedule = parse_cron_schedule(expr)?;
    let after = after.0.to_zoned(TimeZone::UTC).datetime();
    // Filter days first. A weekday restriction on a per-second schedule must
    // not require evaluating every intervening second.
    for year in schedule.years().range(after.year().max(0) as u32..) {
        for month in schedule.months().iter() {
            if let Some(next) = next_in_month(&schedule, after, year as i16, month as i8) {
                return Ok(UtcTimestamp(Offset::UTC.to_timestamp(next)?));
            }
        }
    }
    anyhow::bail!("cron expression `{expr}` did not yield a future run time")
}

fn next_in_month(schedule: &Schedule, after: DateTime, year: i16, month: i8) -> Option<DateTime> {
    if (year, month) < (after.year(), after.month()) {
        return None;
    }
    for ordinal in schedule.days_of_month().iter() {
        let day = Date::new(year, month, ordinal as i8).ok()?;
        if day < after.date()
            || !schedule
                .days_of_week()
                .includes(day.weekday().to_sunday_one_offset() as u32)
        {
            continue;
        }
        let start = if day == after.date() {
            after.hour() as u32 * 3600 + after.minute() as u32 * 60 + after.second() as u32 + 1
        } else {
            0
        };
        if let Some(next) = next_on_day(schedule, day, start) {
            return Some(next);
        }
    }
    None
}

fn next_on_day(schedule: &Schedule, day: Date, start: u32) -> Option<DateTime> {
    for hour in schedule.hours().range(start / 3600..) {
        let remaining = start.saturating_sub(hour * 3600);
        for minute in schedule.minutes().range(remaining / 60..) {
            let seconds = remaining.saturating_sub(minute * 60);
            if let Some(second) = schedule.seconds().range(seconds..).next() {
                return Some(day.at(hour as i8, minute as i8, second as i8, 0));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_advances_strictly_after_the_current_utc_second() -> Result<()> {
        for (expr, after, expected) in [
            (
                "*/15 * * * *",
                "2026-05-01T23:45:00Z",
                "2026-05-02T00:00:00Z",
            ),
            (
                "*/10 * * * * *",
                "2026-05-01T23:59:59.999Z",
                "2026-05-02T00:00:00Z",
            ),
            (
                "0 0 0 ? * SUN",
                "2026-05-01T23:59:59.99Z",
                "2026-05-03T00:00:00Z",
            ),
            (
                "0 0 0 * * 1",
                "2026-05-03T00:00:00Z",
                "2026-05-10T00:00:00Z",
            ),
            (
                "0 0 0 29 FEB *",
                "2024-02-29T00:00:00Z",
                "2028-02-29T00:00:00Z",
            ),
            (
                "9,19 3-12/2 8 1 * Mon-Fri 2026",
                "2026-05-01T08:03:09Z",
                "2026-05-01T08:03:19Z",
            ),
            (
                "9,19 3-12/2 8 1 * Mon-Fri 2026",
                "2026-05-01T08:03:19Z",
                "2026-05-01T08:05:09Z",
            ),
            (
                "0 0 * * *",
                "2026-05-01T00:00:00+09:00",
                "2026-05-01T00:00:00Z",
            ),
        ] {
            let after = UtcTimestamp::parse_from_rfc3339(after)?;
            assert_eq!(
                next_schedule_run_at(expr, after)?,
                UtcTimestamp::parse_from_rfc3339(expected)?,
                "{expr}"
            );
        }
        Ok(())
    }

    #[test]
    fn preserves_large_steps_and_rejects_invalid_fields() -> Result<()> {
        let base = UtcTimestamp::parse_from_rfc3339("2026-05-01T00:00:00Z")?;
        let next = UtcTimestamp::parse_from_rfc3339("2026-05-02T00:00:00Z")?;
        assert_eq!(next_schedule_run_at("*/60 */24 * * *", base)?, next);
        assert!(next_schedule_run_at("0-1/60 0 * * SAT-SUN/8", base).is_err());
        assert_eq!(
            next_schedule_run_at("0-1/60 0 * * FRI-SAT/8,SAT", base)?,
            next
        );
        for expr in [
            "*/0 * * * *",
            "*/4294967296 * * * *",
            "0-88/60 0 * * *",
            "0 0 * * SAT/8",
            "? 0 * * *",
            "0 0 * * 0",
            "0 0 *",
        ] {
            assert!(parse_cron_schedule(expr).is_err(), "{expr}");
        }
        Ok(())
    }

    #[test]
    fn no_future_occurrence_for_invalid_calendar_dates_or_exhausted_years() {
        let base = UtcTimestamp::parse_from_rfc3339("2026-05-01T00:00:00Z").unwrap();
        for expr in ["0 0 31 FEB *", "0 0 0 * * * 2025", "0 0 0 1 MAY * 2026"] {
            assert!(next_schedule_run_at(expr, base).is_err(), "{expr}");
        }
    }
}
