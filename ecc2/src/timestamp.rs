use jiff::{tz::Offset, SignedDuration, Timestamp};
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{
    ops::{Add, Sub},
    sync::LazyLock,
};

/// UTC instant with the existing database and wire representations.
#[derive(Debug, Copy, Clone, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct UtcTimestamp(pub Timestamp);

impl UtcTimestamp {
    pub fn now() -> Self {
        Self(Timestamp::now())
    }

    pub fn parse_from_rfc3339(raw: &str) -> Result<Self, std::io::Error> {
        // Require full dates with offsets. Jiff silently treats :60 as :59.
        static RFC3339: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"^[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt ][0-9]{2}:[0-9]{2}:[0-5][0-9]",
                r"(?:\.[0-9]{1,9}([0-9]+)?)?",
                r"(?:[Zz]|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])$",
            ))
            .unwrap()
        });
        let parts = RFC3339.captures(raw).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "expected RFC 3339 timestamp without leap seconds",
            )
        })?;
        // Historical inputs with precision finer than nanoseconds were truncated.
        let truncated;
        let input = if let Some(excess) = parts.get(1) {
            truncated = format!("{}{}", &raw[..excess.start()], &raw[excess.end()..]);
            &truncated
        } else {
            raw
        };
        input
            .parse()
            .map(Self)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }

    fn precision(self) -> usize {
        let nanos = self.0.subsec_nanosecond();
        match nanos {
            0 => 0,
            n if n % 1_000_000 == 0 => 3,
            n if n % 1_000 == 0 => 6,
            _ => 9,
        }
    }

    // SQLite compares these strings. A whole second must sort before its fractions.
    pub fn to_rfc3339(self) -> String {
        format!(
            "{:.*}",
            self.precision(),
            self.0.display_with_offset(Offset::UTC)
        )
    }

    pub fn format<'f>(&self, format: &'f str) -> impl std::fmt::Display + 'f {
        self.0.strftime(format)
    }

    pub fn timestamp_millis(self) -> i64 {
        self.0.as_nanosecond().div_euclid(1_000_000) as i64
    }

    pub fn signed_duration_since(self, earlier: Self) -> SignedDuration {
        self.0.duration_since(earlier.0)
    }
}

impl std::fmt::Display for UtcTimestamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.strftime("%Y-%m-%d %H:%M:%S"))?;
        let digits = self.precision();
        if digits > 0 {
            let nanos = self.0.subsec_nanosecond().rem_euclid(1_000_000_000);
            let fractional = nanos / 10_i32.pow(9 - digits as u32);
            write!(f, ".{fractional:0digits$}")?;
        }
        write!(f, " UTC")
    }
}

impl Serialize for UtcTimestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(&format_args!("{:.*}", self.precision(), self.0))
    }
}

impl<'de> Deserialize<'de> for UtcTimestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse_from_rfc3339(&String::deserialize(deserializer)?)
            .map_err(serde::de::Error::custom)
    }
}

impl Add<SignedDuration> for UtcTimestamp {
    type Output = Self;
    fn add(self, duration: SignedDuration) -> Self {
        Self(self.0 + duration)
    }
}

impl Sub<SignedDuration> for UtcTimestamp {
    type Output = Self;
    fn sub(self, duration: SignedDuration) -> Self {
        Self(self.0 - duration)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_uses_offset_and_json_uses_zulu_with_grouped_subseconds() {
        for fraction in ["", ".100", ".123400", ".123456700"] {
            let raw = format!("2026-01-01T00:00:00{fraction}+09:00");
            let timestamp = UtcTimestamp::parse_from_rfc3339(&raw).unwrap();
            let expected = format!("2025-12-31T15:00:00{fraction}");
            assert_eq!(timestamp.to_rfc3339(), format!("{expected}+00:00"));
            assert_eq!(
                timestamp.to_string(),
                format!("2025-12-31 15:00:00{fraction} UTC")
            );
            let json = serde_json::to_string(&timestamp).unwrap();
            assert_eq!(json, format!("\"{expected}Z\""));
            assert_eq!(
                serde_json::from_str::<UtcTimestamp>(&json).unwrap(),
                timestamp
            );
        }
    }

    #[test]
    fn preserves_nanoseconds_from_legacy_high_precision_inputs() {
        let raw = "2025-05-06T11:22:33.133456789999+03:30";
        let timestamp = UtcTimestamp::parse_from_rfc3339(raw).unwrap();
        assert_eq!(
            timestamp.to_rfc3339(),
            "2025-05-06T07:52:33.133456789+00:00"
        );
    }

    #[test]
    fn does_not_silently_clamp_an_unrepresentable_leap_second() {
        assert!(UtcTimestamp::parse_from_rfc3339("2016-12-31T23:59:60Z").is_err());
    }

    #[test]
    fn rejects_abbreviated_or_invalid_wall_times() {
        for raw in [
            "2026-04-01T12:00:00+24:00",
            "2026-02-29T00:00:00Z",
            "2026-01-01T12:00Z",
            "20261231T235959Z",
            "2026-01-01T12:00:00",
            "2026-01-01T00:00:00Z[UTC]",
        ] {
            assert!(UtcTimestamp::parse_from_rfc3339(raw).is_err());
        }
    }
}
