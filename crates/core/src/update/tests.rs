use super::*;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("datarig-update-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

fn t(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn on() -> Switches {
    Switches { config_on: true, env_off: false, ci: false, debug_build: false, lock_holder: true }
}

fn known(state: State) -> Cache {
    Cache::Known(PathBuf::from("update.toml"), Box::new(state))
}

/// The install of a test that has one.
const ME: &str = "/opt/homebrew/Cellar/datarig";

fn read_as(path: &Path, me: &str) -> State {
    load(path, Some(Path::new(me))).unwrap()
}

fn read_me(path: &Path) -> State {
    read_as(path, ME)
}

fn set(path: &Path, state: &State) -> std::io::Result<()> {
    change(path, Some(Path::new(ME)), |s| *s = state.clone()).map(drop)
}

fn with(own: Own) -> State {
    State { own: Some(own), ..State::default() }
}

/// A start of `running` on the day `today`, by somebody who used datarig before.
fn at<'a>(running: &str, today: &'a str) -> Start<'a> {
    Start { running: v(running), existing: true, on: true, later: false, today }
}

/// The file as it is written where paths have `/`: on Windows an entry's path is kept with `\\`, which
/// TOML writes between single quotes.
fn written(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap();
    let line = |l: &str| match l.strip_prefix("path = '").and_then(|p| p.strip_suffix("'\n")) {
        Some(p) => format!("path = \"{}\"\n", p.replace('\\', "/")),
        None => l.to_string(),
    };
    text.split_inclusive('\n').map(line).collect()
}

/// What the file is after `text` was changed by `edit` for the install `me`.
fn changed(path: &Path, text: &str, me: &str, edit: impl FnMut(&mut State)) -> String {
    std::fs::write(path, text).unwrap();
    change(path, Some(Path::new(me)), edit).unwrap();
    written(path)
}

#[test]
fn versions_parse_as_the_release_script_takes_them() {
    assert_eq!(v("0.39.0"), Version { major: 0, minor: 39, patch: 0, rc: None });
    assert_eq!(v("1.2.3-rc.4").rc, Some(4));
    assert_eq!(Version::parse_tag("v0.38.3"), Some(v("0.38.3")));
    assert_eq!(Version::parse_tag("0.38.3"), Some(v("0.38.3")));
    for bad in [
        "",
        "1",
        "1.2",
        "1.2.3.4",
        "01.2.3",
        "1.02.3",
        "1.2.03",
        "1.2.3-rc.0",
        "1.2.3-rc.01",
        "1.2.3-beta.1",
        "1.2.3-rc",
        "1.2.3+b",
        "v",
        " 1.2.3",
        "1.2.-3",
        "1.2.3-rc.1.2",
        "99999999999999999999.0.0",
    ] {
        assert_eq!(Version::parse(bad), None, "{bad:?}");
    }
    assert_eq!(v("1.2.3-rc.4").to_string(), "1.2.3-rc.4");
    assert_eq!(v("0.39.0").to_string(), "0.39.0");
    assert_eq!(Version::running().to_string(), env!("CARGO_PKG_VERSION"));
}

#[test]
fn a_release_candidate_comes_before_its_release() {
    let order = ["0.9.9", "0.10.0-rc.1", "0.10.0-rc.2", "0.10.0-rc.10", "0.10.0", "0.10.1", "0.11.0", "1.0.0"];
    for w in order.windows(2) {
        assert!(v(w[0]) < v(w[1]), "{} < {}", w[0], w[1]);
    }
}

#[test]
fn a_missing_file_knows_nothing_and_the_state_round_trips() {
    let d = dir("round");
    let path = d.join(FILE);
    assert_eq!(load(&path, None), Ok(State { empty: true, ..State::default() }));
    assert_eq!(read_me(&path), State { first: true, empty: true, ..with(Own::default()) });
    let state = State {
        last_attempt: Some(t("2026-11-06T09:12:00Z")),
        result: Some(Outcome::Ok),
        etag: Some("W/\"5d1c\"".into()),
        latest: Some(v("0.39.1")),
        latest_date: Some("2026-11-10".into()),
        summary: Some("The grid \"sums\" a range.".into()),
        own: Some(Own {
            seen: Some(v("0.39.0")),
            skipped: Some(v("0.39.1")),
            reminded: Some((v("0.39.1"), t("2026-11-06T09:13:00Z"))),
            sqlite_waits_told: true,
            used: Some("2026-11-06".into()),
        }),
        first: false,
        older_ran: true,
        no_entries: false,
        empty: false,
    };
    set(&path, &state).unwrap();
    let text = written(&path);
    for line in [
        "last_attempt = 2026-11-06T09:12:00Z",
        "result = \"ok\"",
        "latest = \"0.39.1\"",
        "latest_date = 2026-11-10",
        "older_ran = true",
        "sqlite_waits_told = true",
        "[[installs]]\npath = \"/opt/homebrew/Cellar/datarig\"\nseen = \"0.39.0\"",
        "reminded = { version = \"0.39.1\", at = 2026-11-06T09:13:00Z }",
        "used = 2026-11-06",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    assert_eq!(read_me(&path), state);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn times_are_written_in_utc_to_the_second_and_read_at_their_offset() {
    let d = dir("times");
    let path = d.join(FILE);
    let state = State {
        last_attempt: Some(t("2026-11-06T09:12:00.987654321Z")),
        ..with(Own { reminded: Some((v("0.39.1"), t("0999-01-02T03:04:05+09:00"))), ..Own::default() })
    };
    set(&path, &state).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    for line in
        ["last_attempt = 2026-11-06T09:12:00Z", "reminded = { version = \"0.39.1\", at = 0999-01-01T18:04:05Z }"]
    {
        assert!(text.contains(line), "{line}\n{text}");
    }
    let read = read_me(&path);
    assert_eq!(read.last_attempt, Some(t("2026-11-06T09:12:00Z")));
    assert_eq!(read.own.unwrap().reminded, Some((v("0.39.1"), t("0999-01-01T18:04:05Z"))));
    let other = "last_attempt = 2026-11-06T18:12:00.5+09:00\nreminded = { version = \"0.39.1\", at = 2026-11-06 09:13:00-01:30 }\n";
    std::fs::write(&path, other).unwrap();
    let read = read_me(&path);
    assert_eq!(read.last_attempt, Some(t("2026-11-06T09:12:00.5Z")));
    assert_eq!(read.own.unwrap().reminded, Some((v("0.39.1"), t("2026-11-06T10:43:00Z"))));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn every_outcome_round_trips_and_one_a_newer_version_wrote_is_kept() {
    let d = dir("outcomes");
    let path = d.join(FILE);
    for (o, _) in Outcome::NAMES {
        let s = State { result: Some(o), ..State::default() };
        set(&path, &s).unwrap();
        assert_eq!(read_me(&path).result, Some(o));
    }
    std::fs::write(&path, "result = \"captive_portal\"\nfuture = 1\n").unwrap();
    let mut s = read_me(&path);
    assert_eq!(s.result, Some(Outcome::Other));
    s.own.as_mut().unwrap().seen = Some(v("0.39.0"));
    set(&path, &s).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("result = \"captive_portal\""), "{text}");
    assert!(text.contains("future = 1"), "{text}");
    assert!(text.contains("seen = \"0.39.0\""), "{text}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_unreadable_file_is_unknown_and_never_written_over() {
    let d = dir("damaged");
    let path = d.join(FILE);
    for damaged in [
        "last_attempt = \n",
        "last_attempt = \"yesterday\"\n",
        "last_attempt = 2026-11-06T09:12:00\n",
        "latest = \"0.39\"\n",
        "seen = 39\n",
        "latest_date = 2026-11-10T00:00:00Z\n",
        "reminded = { version = \"0.39.1\" }\n",
        "reminded = \"0.39.1\"\n",
        "etag = 5\n",
        "older_ran = 1\n",
        "installs = 5\n",
        "[installs]\npath = \"/a\"\n",
    ] {
        std::fs::write(&path, damaged).unwrap();
        assert_eq!(load(&path, None), Err(Unreadable), "{damaged}");
        let e = set(&path, &with(Own { seen: Some(v("0.39.0")), ..Own::default() })).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidData, "{damaged}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), damaged, "written over");
        let paths = crate::paths::Paths { data: None, state: Some(d.clone()) };
        assert_eq!(Cache::load(&paths, None), Cache::Unreadable(path.clone()));
    }
    // A folder in the file's place cannot be read either.
    let folder = d.join("folder");
    std::fs::create_dir_all(&folder).unwrap();
    assert_eq!(load(&folder, None), Err(Unreadable));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn no_state_directory_is_its_own_case() {
    assert_eq!(Cache::load(&crate::paths::Paths::default(), None), Cache::NoStateDir);
    let now = t("2026-11-06T09:00:00Z");
    assert_eq!(decide(now, &Cache::NoStateDir, &on()), Decision::Off(Off::NoStateDir));
}

#[test]
fn the_check_is_due_once_a_day() {
    let now = t("2026-11-06T09:00:00Z");
    let at = |s: &str| known(State { last_attempt: Some(t(s)), ..State::default() });
    assert_eq!(decide(now, &known(State::default()), &on()), Decision::Due);
    assert_eq!(decide(now, &at("2026-11-05T09:00:01Z"), &on()), Decision::NotDue);
    assert_eq!(decide(now, &at("2026-11-06T09:00:00Z"), &on()), Decision::NotDue);
    assert_eq!(decide(now, &at("2026-11-05T09:00:00Z"), &on()), Decision::Due);
    assert_eq!(decide(now, &at("2025-01-01T00:00:00Z"), &on()), Decision::Due);
    // A failed attempt counts as the day's too.
    let failed = known(State {
        last_attempt: Some(t("2026-11-06T08:00:00Z")),
        result: Some(Outcome::Unreachable),
        ..State::default()
    });
    assert_eq!(decide(now, &failed, &on()), Decision::NotDue);
    // An attempt that never ended (no result) as well.
    let hung = known(State { last_attempt: Some(t("2026-11-06T08:00:00Z")), result: None, ..State::default() });
    assert_eq!(decide(now, &hung, &on()), Decision::NotDue);
    // A clock that went back cannot hold checks off for ever.
    assert_eq!(decide(now, &at("2026-11-06T09:59:00Z"), &on()), Decision::NotDue);
    assert_eq!(decide(now, &at("2026-11-06T10:00:00Z"), &on()), Decision::NotDue, "an hour ahead still counts");
    assert_eq!(decide(now, &at("2026-11-06T10:00:01Z"), &on()), Decision::Due);
    assert_eq!(decide(now, &at("2027-11-06T09:00:00Z"), &on()), Decision::Due);
}

#[test]
fn each_switch_turns_the_check_off() {
    let now = t("2026-11-06T09:00:00Z");
    let c = known(State::default());
    let off = |sw: Switches| decide(now, &c, &sw);
    assert_eq!(off(Switches { env_off: true, ..on() }), Decision::Off(Off::Env));
    assert_eq!(off(Switches { config_on: false, ..on() }), Decision::Off(Off::Config));
    assert_eq!(off(Switches { ci: true, ..on() }), Decision::Off(Off::Ci));
    assert_eq!(off(Switches { debug_build: true, ..on() }), Decision::Off(Off::DebugBuild));
    assert_eq!(off(Switches { lock_holder: false, ..on() }), Decision::Off(Off::SecondInstance));
    assert_eq!(decide(now, &Cache::Unreadable("x".into()), &on()), Decision::Off(Off::Unreadable));
    // The environment wins over the config, and the config is named before the rest.
    let all = Switches { config_on: false, env_off: true, ci: true, debug_build: true, lock_holder: false };
    assert_eq!(off(all), Decision::Off(Off::Env));
    assert_eq!(off(Switches { env_off: false, ..all }), Decision::Off(Off::Config));
}

#[test]
fn a_debug_build_never_decides_to_check() {
    // What `cargo test` builds: whatever the config, the file and the environment say.
    let now = t("2026-11-06T09:00:00Z");
    let sw = Switches::new(true, false, false, true);
    assert_eq!(sw.debug_build, cfg!(debug_assertions));
    if cfg!(debug_assertions) {
        assert_eq!(decide(now, &known(State::default()), &sw), Decision::Off(Off::DebugBuild));
    }
}

#[test]
fn claim_and_record() {
    let now = t("2026-11-06T09:00:00Z");
    let mut s =
        State { result: Some(Outcome::Ok), latest: Some(v("0.39.0")), etag: Some("a".into()), ..State::default() };
    s.claim(now);
    assert_eq!((s.last_attempt, s.result), (Some(now), None));
    s.record(Answer::Failed(Outcome::TimedOut));
    assert_eq!(s.result, Some(Outcome::TimedOut));
    assert_eq!((s.latest, s.etag.as_deref()), (Some(v("0.39.0")), Some("a")), "a failure keeps what was known");
    s.record(Answer::NotModified);
    assert_eq!((s.result, s.latest), (Some(Outcome::NotModified), Some(v("0.39.0"))));
    let r = Release { version: v("0.39.1"), date: Some("2026-11-10".into()), summary: Some("New.".into()) };
    s.record(Answer::Release(r, Some("b".into())));
    assert_eq!(s.result, Some(Outcome::Ok));
    assert_eq!(
        (s.latest, s.latest_date.as_deref(), s.summary.as_deref(), s.etag.as_deref()),
        (Some(v("0.39.1")), Some("2026-11-10"), Some("New."), Some("b"))
    );
    // A release without a summary does not keep the last one's.
    s.record(Answer::Release(Release { version: v("0.39.2"), date: None, summary: None }, None));
    assert_eq!((s.summary, s.latest_date, s.etag), (None, None, None));
}

#[test]
fn the_notice_tells_about_a_newer_release_until_skipped_and_again_a_week_after_closing() {
    let now = t("2026-11-06T09:00:00Z");
    let running = v("0.39.0");
    let base = State { latest: Some(v("0.39.1")), ..with(Own::default()) };
    let notice = |now, cache: &Cache, sw: &Switches, running: &Version| {
        cache.state().filter(|_| tells(now, cache, sw)).and_then(|s| s.to_tell(now, running))
    };
    let notice_for = |s: &State, sw: Switches| notice(now, &known(s.clone()), &sw, &running);
    assert_eq!(notice_for(&base, on()), Some(v("0.39.1")));
    // Not newer.
    for l in ["0.39.0", "0.38.3", "0.39.1-rc.1"] {
        assert_eq!(notice_for(&State { latest: Some(v(l)), ..with(Own::default()) }, on()), None, "{l}");
    }
    assert_eq!(notice_for(&State::default(), on()), None);
    // Skipped, but a newer one is told about.
    let mut s = base.clone();
    s.skip(v("0.39.1"));
    assert_eq!(notice_for(&s, on()), None);
    s.latest = Some(v("0.39.2"));
    assert_eq!(notice_for(&s, on()), Some(v("0.39.2")));
    // Closed: back after seven days, and at once for a newer version.
    let mut s = base.clone();
    s.remind(v("0.39.1"), t("2026-11-01T09:00:01Z"));
    assert_eq!(notice_for(&s, on()), None);
    s.remind(v("0.39.1"), t("2026-10-30T09:00:01Z"));
    assert_eq!(notice_for(&s, on()), None, "a second short of seven days");
    s.remind(v("0.39.1"), t("2026-10-30T09:00:00Z"));
    assert_eq!(notice_for(&s, on()), Some(v("0.39.1")));
    s.remind(v("0.39.0"), t("2026-11-06T08:00:00Z"));
    assert_eq!(notice_for(&s, on()), Some(v("0.39.1")));
    // A close in the future (the clock went back) holds nothing off.
    s.remind(v("0.39.1"), t("2026-11-06T10:00:00Z"));
    assert_eq!(notice_for(&s, on()), None, "an hour ahead still counts");
    s.remind(v("0.39.1"), t("2026-11-06T10:00:01Z"));
    assert_eq!(notice_for(&s, on()), Some(v("0.39.1")));
    s.remind(v("0.39.1"), t("2026-11-08T09:00:00Z"));
    assert_eq!(notice_for(&s, on()), Some(v("0.39.1")));
    // Checks off: no notice. A second instance tells (it does not check).
    for sw in [
        Switches { config_on: false, ..on() },
        Switches { env_off: true, ..on() },
        Switches { ci: true, ..on() },
        Switches { debug_build: true, ..on() },
    ] {
        assert_eq!(notice_for(&base, sw), None, "{sw:?}");
    }
    assert_eq!(notice_for(&base, Switches { lock_holder: false, ..on() }), Some(v("0.39.1")));
    assert_eq!(notice(now, &Cache::Unreadable("x".into()), &on(), &running), None);
    assert_eq!(notice(now, &Cache::NoStateDir, &on(), &running), None);
    assert_eq!(notice_for(&State { own: None, ..base.clone() }, on()), None, "it could not be closed");
    // Taken by one window, it is not there for the next.
    let mut s = base;
    assert_eq!(s.take_notice(now, &running), Some(v("0.39.1")));
    assert_eq!(s.take_notice(now, &running), None);
}

#[test]
fn whats_new_shows_once_after_an_update() {
    let running = v("0.39.0");
    let day = "2026-11-10";
    // What it shows, what is seen then, and that the next window gets nothing.
    let take = |seen: Option<&str>, existing: bool, on: bool| {
        let mut s = with(Own { seen: seen.map(v), ..Own::default() });
        let start = Start { existing, on, ..at("0.39.0", day) };
        let show = s.take_whats_new(&start);
        assert_eq!(s.clone().take_whats_new(&start), None);
        let own = s.own.unwrap();
        assert_eq!(own.used.as_deref(), Some(day));
        (show, own.seen.unwrap())
    };
    // An update: the versions after the last one seen.
    assert_eq!(take(Some("0.38.3"), true, true), (Some(Some(v("0.38.3"))), running));
    // The same version, or an older one (a downgrade): nothing, and the newest stays.
    assert_eq!(take(Some("0.39.0"), true, true), (None, running));
    assert_eq!(take(Some("0.40.0"), true, true), (None, v("0.40.0")));
    // A first start: nothing is new, but the version is kept.
    assert_eq!(take(None, false, true), (None, running));
    // A user from before What's new: the running version's notes.
    assert_eq!(take(None, true, true), (Some(None), running));
    // Turned off: never by itself, but the version still advances.
    assert_eq!(take(Some("0.38.3"), true, false), (None, running));
    // Not now: nothing is taken. A first start has nothing to wait for.
    let mut s = with(Own { seen: Some(v("0.38.3")), ..Own::default() });
    let before = s.clone();
    assert_eq!(s.take_whats_new(&Start { later: true, ..at("0.39.0", day) }), None);
    assert_eq!(s, before);
    let mut s = with(Own::default());
    s.take_whats_new(&Start { existing: false, later: true, ..at("0.39.0", day) });
    assert_eq!(s.own.unwrap().seen, Some(running));
    // Not known which install, or its entry cannot be read: nothing.
    assert_eq!(State::default().take_whats_new(&at("0.39.0", day)), None);
}

/// What happens to a file, one after another.
enum Step {
    /// The file is this now.
    File(&'static str),
    /// The install in a folder starts with a version, and a write to a SQLite file waits: whether its
    /// user is told.
    Waits(&'static str, &'static str, bool),
    /// It starts, and nothing waits.
    Starts(&'static str, &'static str),
    /// 0.65.1 or an older version starts, which leaves this `seen` at the top.
    Older(&'static str),
}

/// When the user is told that writes to SQLite files wait for a commit ([`State::sqlite_waits_to_tell`]), as
/// a table. Each case: what it is, whether datarig was used before its first start, and what happens.
#[test]
fn that_writes_to_sqlite_files_wait_is_never_missing_and_never_told_to_who_began_later() {
    use Step::*;
    const NEW: &str = "[[installs]]\npath = \"/brew\"\nseen = \"0.66.0\"\n";
    let cases: &[(&str, bool, &[Step])] = &[
        ("a first start of datarig", false, &[Waits("/brew", "0.66.0", false), Waits("/brew", "0.67.0", false)]),
        ("used before, nothing kept", true, &[Waits("/brew", "0.66.0", true), Waits("/brew", "0.67.0", false)]),
        (
            "0.64.1 ran",
            true,
            &[File("seen = \"0.64.1\"\n"), Waits("/brew", "0.66.0", true), Waits("/brew", "0.66.0", false)],
        ),
        (
            "0.65.1 ran",
            true,
            &[File("seen = \"0.65.1\"\n"), Waits("/brew", "0.66.0", true), Waits("/brew", "0.67.0", false)],
        ),
        (
            "0.65.1 ran and had not told it yet",
            true,
            &[
                File("seen = \"0.65.1\"\ntell_sqlite_waits = true\n"),
                Waits("/brew", "0.66.0", true),
                Waits("/brew", "0.66.0", false),
            ],
        ),
        ("began with 0.66.0, another install comes later", true, &[File(NEW), Waits("/envs/x", "0.66.0", false)]),
        (
            "Homebrew at 0.65.1 first, conda from 0.64.1 later",
            true,
            &[File("seen = \"0.65.1\"\n"), Waits("/brew", "0.66.0", true), Waits("/envs/x", "0.66.0", true)],
        ),
        (
            "two conda environments, one updated later",
            true,
            &[
                File("seen = \"0.64.1\"\n"),
                Waits("/envs/x", "0.66.0", true),
                Waits("/envs/y", "0.67.0", true),
                Waits("/envs/x", "0.67.0", false),
                Waits("/envs/y", "0.67.0", false),
            ],
        ),
        ("only the check's answer is kept", true, &[File("latest = \"0.66.0\"\n"), Waits("/brew", "0.66.0", true)]),
        (
            "from before What's new: the first install has an entry, the other comes later",
            true,
            &[Waits("/brew", "0.66.0", true), Waits("/envs/x", "0.66.0", true)],
        ),
        (
            "the same, and nothing waited in the first",
            true,
            &[Starts("/brew", "0.66.0"), Waits("/envs/x", "0.66.0", true), Waits("/brew", "0.66.0", true)],
        ),
        (
            "the version is in the folder's name: at each update, as it could be any install",
            true,
            &[File("seen = \"0.64.1\"\n"), Waits("/d-0.66.0/d", "0.66.0", true), Waits("/d-0.67.0/d", "0.67.0", true)],
        ),
        (
            "the same, began with 0.66.0",
            false,
            &[Waits("/d-0.66.0/d", "0.66.0", false), Waits("/d-0.67.0/d", "0.67.0", false)],
        ),
        (
            "nothing waited before the next update",
            true,
            &[File("seen = \"0.64.1\"\n"), Starts("/brew", "0.66.0"), Waits("/brew", "0.67.0", true)],
        ),
        (
            "began with 0.66.0, put back to 0.64.1, and updated again",
            false,
            &[Waits("/brew", "0.66.0", false), Older("0.64.1"), Waits("/brew", "0.66.0", true)],
        ),
        (
            "0.65.1 beside it tells its own and goes on",
            true,
            &[
                File("seen = \"0.65.0\"\ntell_sqlite_waits = true\n"),
                Starts("/brew", "0.66.0"),
                Older("0.65.1"),
                Waits("/brew", "0.66.0", true),
                Waits("/envs/x", "0.66.0", true),
            ],
        ),
    ];
    let d = dir("sqlite");
    let path = d.join(FILE);
    for (what, used, steps) in cases {
        let _ = std::fs::remove_file(&path);
        // After its first start datarig was used.
        let mut used = *used;
        for (i, step) in steps.iter().enumerate() {
            let mut start = |me: &str, running: &str| {
                let start = Start { existing: used, ..at(running, "2026-12-28") };
                change(&path, Some(Path::new(me)), |s| s.take_whats_new(&start)).unwrap();
                used = true;
                Start { existing: true, ..start }
            };
            match step {
                File(text) => std::fs::write(&path, text).unwrap(),
                Older(seen) => {
                    let text = std::fs::read_to_string(&path).unwrap();
                    std::fs::write(&path, saved_by_0_65_1(&text, seen, None)).unwrap();
                }
                Starts(me, running) => drop(start(me, running)),
                Waits(me, running, want) => {
                    let start = start(me, running);
                    let take = || change(&path, Some(Path::new(me)), |s| s.take_sqlite_waits(&start)).unwrap().1;
                    assert_eq!(take(), *want, "{what}, step {i}: {}", std::fs::read_to_string(&path).unwrap());
                    assert!(!take(), "{what}, step {i}: not twice, nor in a second window");
                }
            }
        }
    }
    // The first entry made by an answer to the notice, at a start that could not take What's new.
    let text = changed(&path, "latest = \"0.67.0\"\n", "/brew", |s| s.skip(v("0.67.0")));
    assert!(text.contains("older_ran = true"), "{text}");
    assert!(read_as(&path, "/envs/x").sqlite_waits_to_tell(&at("0.66.0", "2026-12-28")));
    // An entry that cannot be read keeps nothing: told in each run rather than never.
    std::fs::write(&path, "seen = \"0.64.1\"\n\n[[installs]]\npath = \"/brew\"\nseen = 1\n").unwrap();
    let broken = read_as(&path, "/brew");
    assert!(broken.own.is_none() && broken.sqlite_waits_to_tell(&at("0.66.0", "2026-12-28")));
    // Said while the first steps are up, before What's new could show: the notes still come.
    std::fs::write(&path, "seen = \"0.64.1\"\n").unwrap();
    let say = |s: &mut State| s.take_sqlite_waits(&Start { later: true, ..at("0.66.0", "2026-12-28") });
    assert!(change(&path, Some(Path::new("/envs/x")), say).unwrap().1);
    assert_eq!(read_as(&path, "/envs/x").take_whats_new(&at("0.66.0", "2026-12-28")), Some(Some(v("0.64.1"))));
    let _ = std::fs::remove_dir_all(&d);
}

/// A file as 0.65.1 leaves it.
const OLD: &str = "# mine\nlast_attempt = 2026-12-27T09:12:00Z\nresult = \"ok\"\nlatest = \"0.66.0\"\nseen = \"0.65.1\"\n\
     skipped = \"0.66.0\"\nreminded = { version = \"0.65.1\", at = 2026-12-26T10:00:00Z }\nfuture = 1\n";

#[test]
fn an_install_starts_from_what_an_older_version_kept_for_all() {
    let d = dir("carry");
    let path = d.join(FILE);
    let day = "2026-12-28";
    std::fs::write(&path, OLD).unwrap();
    let own = read_me(&path).own.unwrap();
    assert_eq!((own.seen, own.skipped), (Some(v("0.65.1")), Some(v("0.66.0"))));
    assert_eq!(own.reminded.unwrap().0, v("0.65.1"));
    // The first start: the notes since then. What is at the top stays for the older version.
    let mut show = None;
    let text = changed(&path, OLD, ME, |s| show = s.take_whats_new(&at("0.66.0", day)));
    assert_eq!(show, Some(Some(v("0.65.1"))));
    assert!(text.starts_with(OLD), "{text}");
    let entry = "\n[[installs]]\npath = \"/opt/homebrew/Cellar/datarig\"\nseen = \"0.66.0\"\nskipped = \"0.66.0\"\n\
                 reminded = { version = \"0.65.1\", at = 2026-12-26T10:00:00Z }\nused = 2026-12-28\n";
    assert_eq!(&text[OLD.len()..], entry);
    // Another install, first started later: what any install has shown is not shown again, but newer
    // notes are.
    let mut other = read_as(&path, "/envs/x");
    assert_eq!(other.clone().take_whats_new(&at("0.66.0", day)), None);
    assert_eq!(other.take_whats_new(&at("0.67.0", day)), Some(Some(v("0.66.0"))));
    // Folders whose names are not Unicode, and differ in that only, are two installs.
    #[cfg(unix)]
    {
        let odd = |b: &[u8]| PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b));
        let (one, two, spelled) = (odd(b"/envs/\xff"), odd(b"/envs/\xfe"), PathBuf::from("/envs/\\xff"));
        let before = std::fs::read_to_string(&path).unwrap();
        change(&path, Some(&one), |s| s.skip(v("0.68.0"))).unwrap();
        let own = |p: &Path| load(&path, Some(p)).unwrap();
        assert_eq!((own(&one).first, own(&two).first, own(&spelled).first), (false, true, true));
        assert_eq!(own(&one).own.unwrap().skipped, Some(v("0.68.0")));
        std::fs::write(&path, before).unwrap();
    }
    // From then on each has its own.
    change(&path, Some(Path::new("/envs/x")), |s| {
        s.take_whats_new(&at("0.67.0", day));
        s.skip(v("0.68.0"));
    })
    .unwrap();
    let mut me = read_me(&path);
    assert_eq!(me.own.as_ref().unwrap().skipped, Some(v("0.66.0")));
    assert_eq!(me.take_whats_new(&at("0.67.0", day)), Some(Some(v("0.66.0"))));
    let _ = std::fs::remove_dir_all(&d);
}

/// How 0.65.1 writes the file, copied from there: the keys it knows, at the top.
fn saved_by_0_65_1(text: &str, seen: &str, skipped: Option<&str>) -> String {
    let mut doc = text.parse::<DocumentMut>().unwrap();
    let mut put = |key: &str, value: Option<Value>| match value {
        Some(v) => doc[key] = Item::Value(v),
        None => {
            doc.remove(key);
        }
    };
    put("last_attempt", Some(datetime(t("2026-12-29T09:00:00Z")).into()));
    put("result", Some("not_modified".into()));
    put("seen", Some(seen.into()));
    put("skipped", skipped.map(Into::into));
    put("tell_sqlite_waits", None);
    doc.to_string()
}

#[test]
fn an_older_version_beside_it_and_this_one_leave_each_other_alone() {
    let d = dir("older");
    let path = d.join(FILE);
    let text = changed(&path, OLD, ME, |s| {
        s.take_whats_new(&at("0.66.0", "2026-12-28"));
        s.skip(v("0.67.0"));
    });
    let mine = read_me(&path).own;
    let after = saved_by_0_65_1(&text, "0.65.1", None);
    std::fs::write(&path, &after).unwrap();
    let now = read_me(&path);
    assert_eq!(now.own, mine);
    assert_eq!(now.last_attempt, Some(t("2026-12-29T09:00:00Z")), "one request a day, whoever makes it");
    // And what this version writes then leaves the older one's.
    let text = changed(&path, &after, ME, |s| s.remind(v("0.67.0"), t("2026-12-29T10:00:00Z")));
    let top = &text[..text.find("[[installs]]").unwrap()];
    assert_eq!(top, &after[..after.find("[[installs]]").unwrap()]);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_damaged_entry_is_its_install_s_alone_and_stays() {
    let d = dir("entry");
    let path = d.join(FILE);
    let text = "latest = \"0.67.0\"\n\n[[installs]]\npath = \"/a\"\nseen = 66\nmore = true\n\n[[installs]]\nseen = \"0.60.0\"\n\n\
                [[installs]]\npath = \"/b\"\nseen = \"0.65.1\"\nnew = [1]\n";
    std::fs::write(&path, text).unwrap();
    // Its own: nothing by itself, nothing written over; the check goes on.
    let a = read_as(&path, "/a");
    assert_eq!((a.own.as_ref(), a.latest), (None, Some(v("0.67.0"))));
    let same = changed(&path, text, "/a", |s| {
        assert_eq!(s.take_whats_new(&at("0.66.0", "2026-12-28")), None);
        assert_eq!(s.take_notice(t("2026-12-28T00:00:00Z"), &v("0.66.0")), None);
        s.skip(v("0.67.0"));
    });
    assert_eq!(same, text);
    let claimed = changed(&path, text, "/a", |s| s.claim(t("2026-12-28T00:00:00Z")));
    assert!(claimed.contains("last_attempt = 2026-12-28T00:00:00Z") && claimed.contains("seen = 66\nmore = true"));
    // Another's: no matter, and kept with what this version does not know.
    let after = changed(&path, text, "/b", |s| s.skip(v("0.67.0")));
    assert_eq!(after, format!("{text}skipped = \"0.67.0\"\n"));
    let after = changed(&path, text, "/c", |s| s.skip(v("0.67.0")));
    assert_eq!(after, format!("{text}\n[[installs]]\npath = \"/c\"\nseen = \"0.65.1\"\nskipped = \"0.67.0\"\n"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn of_too_many_installs_the_one_not_used_for_longest_goes() {
    let d = dir("many");
    let path = d.join(FILE);
    let run = |me: &str, day: &str| {
        change(&path, Some(Path::new(me)), |s| s.take_whats_new(&at("0.66.0", day))).unwrap();
    };
    let kept = || -> Vec<String> {
        let doc = written(&path).parse::<DocumentMut>().unwrap();
        entries(&doc).unwrap().iter().map(|t| t["path"].as_str().unwrap().to_string()).collect()
    };
    for i in 0..INSTALLS {
        run(&format!("/{i}"), &format!("2026-{:02}-{:02}", 1 + i / 28, 1 + i % 28));
    }
    assert_eq!(kept().len(), INSTALLS);
    // The first is used again, so the second goes; that no such folder is there says nothing.
    run("/0", "2026-12-01");
    run("/new", "2026-12-02");
    let now = kept();
    assert_eq!(now.len(), INSTALLS);
    assert!(now.contains(&"/0".into()) && now.contains(&"/new".into()) && !now.contains(&"/1".into()), "{now:?}");
    // A file with far too many is made short at once.
    let many: String = (0..5000).map(|i| format!("[[installs]]\npath = \"/many/{i}\"\n")).collect();
    std::fs::write(&path, many).unwrap();
    run("/one", "2026-12-03");
    assert!(kept().len() == INSTALLS && kept().contains(&"/one".into()));
    for i in 0..INSTALLS {
        run(&format!("/{i}"), &format!("2026-{:02}-{:02}", 1 + i / 28, 1 + i % 28));
    }
    // Never the running one, also with a clock that is years behind.
    run("/late", "2001-01-01");
    let now = kept();
    assert!(now.len() == INSTALLS && now.contains(&"/late".into()) && !now.contains(&"/0".into()), "{now:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn a_change_that_changes_nothing_writes_nothing() {
    let d = dir("nothing");
    let path = d.join(FILE);
    change(&path, Some(Path::new(ME)), |_| ()).unwrap();
    assert!(!path.exists());
    let run = |s: &mut State| s.take_whats_new(&at("0.66.0", "2026-12-28"));
    change(&path, Some(Path::new(ME)), run).unwrap();
    let written = std::fs::metadata(&path).unwrap().modified().unwrap();
    change(&path, Some(Path::new(ME)), run).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), written, "once a day");
    let _ = std::fs::remove_dir_all(&d);
}
