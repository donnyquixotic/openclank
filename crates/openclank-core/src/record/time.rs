//! The time a record is written, as its `at` field holds it.

use std::time::{SystemTime, UNIX_EPOCH};

use super::Record;

impl Record {
    /// When the record was written, in milliseconds since 1970; `None` for
    /// an `at` this build doesn't write.
    #[must_use]
    pub fn millis(&self) -> Option<u64> {
        millis(&self.at)
    }
}

/// The current time as RFC 3339 UTC with milliseconds.
pub(super) fn now() -> String {
    timestamp(SystemTime::now())
}

/// `time` as RFC 3339 UTC with milliseconds, as a record's `at` holds it; a
/// time before 1970 reads as 1970, which only a broken clock gives.
#[must_use]
pub fn timestamp(time: SystemTime) -> String {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since.as_secs();
    let (year, month, day) = civil_from_days(seconds / 86_400);
    let (hour, minute, second) = (seconds / 3600 % 24, seconds / 60 % 60, seconds % 60);
    let millis = since.subsec_millis();
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// The milliseconds since 1970 of `at`, written as [`timestamp`] writes
/// it.
fn millis(at: &str) -> Option<u64> {
    let bytes = at.as_bytes();
    let separators = [
        (4, b'-'),
        (7, b'-'),
        (10, b'T'),
        (13, b':'),
        (16, b':'),
        (19, b'.'),
        (23, b'Z'),
    ];
    if bytes.len() != 24 || separators.iter().any(|&(at, byte)| bytes[at] != byte) {
        return None;
    }
    let number = |from: usize, to: usize| {
        let digits = at.get(from..to)?;
        let all = digits.bytes().all(|byte| byte.is_ascii_digit());
        all.then_some(digits)?.parse::<u64>().ok()
    };
    let days = days_from_civil(number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let seconds = days * 86_400 + number(11, 13)? * 3600 + number(14, 16)? * 60 + number(17, 19)?;
    Some(seconds * 1000 + number(20, 23)?)
}

/// The days from 1970-01-01 to the proleptic Gregorian date, by Howard
/// Hinnant's `days_from_civil`, the inverse of [`civil_from_days`].
const fn days_from_civil(year: u64, month: u64, day: u64) -> u64 {
    let year = if month <= 2 {
        year.saturating_sub(1)
    } else {
        year
    };
    let era = year / 400;
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = ((153 * month_index + 2) / 5 + day).saturating_sub(1);
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    (era * 146_097 + day_of_era).saturating_sub(719_468)
}

/// The proleptic Gregorian date `days` after 1970-01-01, by Howard
/// Hinnant's `civil_from_days`
/// (<https://howardhinnant.github.io/date_algorithms.html#civil_from_days>).
const fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + (month <= 2) as u64;
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn times_are_utc_with_milliseconds() {
        let at = |millis| timestamp(UNIX_EPOCH + Duration::from_millis(millis));
        assert_eq!(at(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(951_782_400_123), "2000-02-29T00:00:00.123Z");
        assert_eq!(at(1_794_787_199_999), "2026-11-15T23:59:59.999Z");
    }

    #[test]
    fn a_time_written_reads_back_and_another_form_does_not() {
        for written in [0, 951_782_400_123, 1_794_787_199_999] {
            let at = timestamp(UNIX_EPOCH + Duration::from_millis(written));
            assert_eq!(millis(&at), Some(written), "{at}");
        }
        for other in [
            "",
            "2026-11-15T23:59:59Z",
            "2026-11-15 23:59:59.999Z",
            "2026-11-15T23:59:5x.999Z",
        ] {
            assert_eq!(millis(other), None, "{other}");
        }
        // Before 1970 reads as 1970, as a broken clock writes it.
        assert_eq!(millis("0000-00-00T00:00:00.000Z"), Some(0));
    }
}
