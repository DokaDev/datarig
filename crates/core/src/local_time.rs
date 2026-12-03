//! The local time zone, and the local time of day and file name stamps read in it.

use std::time::SystemTime;

use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};

/// The local time zone: the one the `TZ` environment variable names, else the system's. A `TZ`
/// that names no zone is passed over for the system's zone; with no zone at all, UTC.
pub fn zone() -> TimeZone {
    TimeZone::try_system().or_else(|_| TimeZone::try_system_with_tz_env(None)).unwrap_or(TimeZone::UTC)
}

/// `at` as an instant; one past the years -9999 to 9999 as the nearest end of them.
pub fn timestamp(at: SystemTime) -> Timestamp {
    Timestamp::try_from(at).unwrap_or(if at < SystemTime::UNIX_EPOCH { Timestamp::MIN } else { Timestamp::MAX })
}

/// `at` in the local time zone as a stamp for a file's name: `20240305-070809`.
pub fn file_stamp(at: SystemTime) -> String {
    stamp_in(at, zone())
}

/// The local time of day at `at`: (hour, minute).
pub fn time_of_day(at: SystemTime) -> (u32, u32) {
    time_of_day_in(at, zone())
}

fn stamp_in(at: SystemTime, tz: TimeZone) -> String {
    in_zone(at, tz).strftime("%Y%m%d-%H%M%S").to_string()
}

fn time_of_day_in(at: SystemTime, tz: TimeZone) -> (u32, u32) {
    let local = in_zone(at, tz);
    (local.hour().unsigned_abs().into(), local.minute().unsigned_abs().into())
}

fn in_zone(at: SystemTime, tz: TimeZone) -> ZonedDateTime {
    timestamp(at).to_zoned_datetime(tz)
}

#[cfg(test)]
mod tests;
