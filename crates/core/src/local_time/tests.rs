use super::*;
use std::time::{Duration, UNIX_EPOCH};

/// `secs` seconds and `millis` milliseconds after 1970-01-01 00:00:00 UTC (before it when
/// `secs` is negative).
fn at(secs: i64, millis: u64) -> SystemTime {
    let after = UNIX_EPOCH.checked_add(Duration::from_millis(millis)).unwrap();
    match u64::try_from(secs) {
        Ok(s) => after + Duration::from_secs(s),
        Err(_) => after - Duration::from_secs(secs.unsigned_abs()),
    }
}

/// How the local zone shows an instant: (zone, seconds and milliseconds after 1970-01-01 UTC,
/// file name stamp, time of day).
type Shown = (&'static str, i64, u64, &'static str, (u32, u32));

const LOCAL: &[Shown] = &[
    ("UTC", 0, 0, "19700101-000000", (0, 0)),
    ("UTC", -1, 0, "19691231-235959", (23, 59)),
    // Seconds are cut, not rounded.
    ("Asia/Kolkata", 1_709_602_689, 999, "20240305-070809", (7, 8)),
    ("America/New_York", 1_704_085_199, 0, "20231231-235959", (23, 59)),
    ("America/New_York", 1_719_835_200, 0, "20240701-080000", (8, 0)),
    ("America/New_York", 1_710_054_000, 0, "20240310-030000", (3, 0)),
    ("Pacific/Chatham", 1_704_067_200, 0, "20240101-134500", (13, 45)),
    ("Australia/Lord_Howe", 1_728_142_200, 0, "20241006-023000", (2, 30)),
];

/// Set in the child processes of `times_are_read_in_the_local_zone`, which print how the local
/// zone shows each instant of [`LOCAL`].
const LOCAL_CHILD: &str = "DATARIG_TEST_LOCAL_TIME_CHILD";

/// Each instant of [`LOCAL`] as a child process shows it, with `TZ` set to `tz` or unset.
fn shown_with_tz(tz: Option<&str>) -> Vec<String> {
    let mut child = std::process::Command::new(std::env::current_exe().unwrap());
    child.args(["--exact", "local_time::tests::times_are_read_in_the_local_zone", "--nocapture"]);
    child.env(LOCAL_CHILD, "1");
    match tz {
        Some(tz) => child.env("TZ", tz),
        None => child.env_remove("TZ"),
    };
    let out = child.output().unwrap();
    assert!(out.status.success(), "TZ={tz:?}: {}", String::from_utf8_lossy(&out.stderr));
    let shown: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        // The test harness may write its own text before the first line on the same line.
        .filter_map(|line| line.split_once("local\t"))
        .map(|(_, shown)| shown.to_string())
        .collect();
    assert_eq!(shown.len(), LOCAL.len(), "TZ={tz:?}");
    shown
}

#[test]
fn times_are_read_in_each_zone() {
    for (zone, secs, millis, stamp, time) in LOCAL {
        let (t, tz) = (at(*secs, *millis), TimeZone::get(zone).unwrap());
        assert_eq!(stamp_in(t, tz.clone()), *stamp, "{zone}, {secs} seconds after 1970-01-01 UTC");
        assert_eq!(time_of_day_in(t, tz), *time, "{zone}, {secs} seconds after 1970-01-01 UTC");
    }
}

#[test]
fn a_time_past_the_years_kept_is_the_nearest_one_kept() {
    // About the year 22000 and 18000 BC; a Windows clock holds only the years 1601 to 30827.
    let far = Duration::from_secs(20_000 * 366 * 86_400);
    assert_eq!(timestamp(UNIX_EPOCH + far), Timestamp::MAX);
    assert_eq!(stamp_in(UNIX_EPOCH + far, TimeZone::UTC), "99991230-220000");
    if let Some(early) = UNIX_EPOCH.checked_sub(far) {
        assert_eq!(timestamp(early), Timestamp::MIN);
    }
    assert_eq!(timestamp(at(1_709_602_689, 999)).as_millisecond(), 1_709_602_689_999);
}

#[test]
fn times_are_read_in_the_local_zone() {
    if std::env::var_os(LOCAL_CHILD).is_some() {
        for (_, secs, millis, ..) in LOCAL {
            let t = at(*secs, *millis);
            let (h, m) = time_of_day(t);
            println!("local\t{} {h:02}:{m:02}", file_stamp(t));
        }
        return;
    }
    let mut zones: Vec<&str> = LOCAL.iter().map(|(zone, ..)| *zone).collect();
    zones.dedup();
    for zone in zones {
        let shown = shown_with_tz(Some(zone));
        for ((_, secs, _, stamp, (h, m)), got) in LOCAL.iter().zip(&shown).filter(|((z, ..), _)| *z == zone) {
            assert_eq!(*got, format!("{stamp} {h:02}:{m:02}"), "TZ={zone}, {secs} seconds after 1970-01-01 UTC");
        }
    }
    assert_eq!(shown_with_tz(Some("No/Such_Zone")), shown_with_tz(None), "a TZ that names no zone: the system's zone");
}
