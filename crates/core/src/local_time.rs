//! The local time zone, and the local time of day and file name stamps read in it.

use std::time::SystemTime;

use jiff::tz::TimeZone;

/// The local time zone: the one the `TZ` environment variable names, else the system's. A `TZ`
/// that names no zone is passed over for the system's zone; with no zone at all, UTC.
pub fn zone() -> TimeZone {
    TimeZone::try_system().or_else(|_| TimeZone::try_system_with_tz_env(None)).unwrap_or(TimeZone::UTC)
}

/// `at` in the local time zone as a stamp for a file's name: `20240305-070809`.
pub fn file_stamp(at: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(at).format("%Y%m%d-%H%M%S").to_string()
}

/// The local time of day at `at`: (hour, minute).
pub fn time_of_day(at: SystemTime) -> (u32, u32) {
    use chrono::Timelike;
    let local = chrono::DateTime::<chrono::Local>::from(at);
    (local.hour(), local.minute())
}

#[cfg(test)]
mod tests;
