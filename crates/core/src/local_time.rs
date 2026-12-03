//! The local time zone.

use jiff::tz::TimeZone;

/// The local time zone: the one the `TZ` environment variable names, else the system's. A `TZ`
/// that names no zone is passed over for the system's zone; with no zone at all, UTC.
pub fn zone() -> TimeZone {
    TimeZone::try_system().or_else(|_| TimeZone::try_system_with_tz_env(None)).unwrap_or(TimeZone::UTC)
}
