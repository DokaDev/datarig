use super::*;
use crate::sql::risk::{NotLocal, ReadOnlyBlock, SetProblem};

fn profile(driver: &str) -> ConnectionConfig {
    ConnectionConfig { name: "orders".into(), driver: driver.into(), ..ConnectionConfig::default() }
}

fn presets() -> Vec<SessionPreset> {
    vec![
        SessionPreset::new(
            "reporting",
            Dbms::Postgres,
            vec!["SET statement_timeout = '30s'".into(), "SET work_mem = '64MB'".into()],
        ),
        SessionPreset::new("my_ro", Dbms::MySql, vec!["SET SESSION sql_mode = 'ANSI_QUOTES'".into()]),
        SessionPreset::new("role", Dbms::Postgres, vec!["SET ROLE reporting".into()]),
    ]
}

fn mapped() -> Policy {
    Policy {
        session: SessionMap {
            postgres: Some("reporting".into()),
            mysql: Some("my_ro".into()),
            sqlite: None,
            sqlserver: None,
        },
        ..Policy::default()
    }
}

fn sql(p: &SessionPlan) -> Vec<String> {
    p.statements().into_iter().map(|s| s.sql).collect()
}

#[test]
fn nothing_set_is_the_intents_only() {
    let p = plan(&profile("postgres"), &Policy::default(), Defaults::default(), &presets()).unwrap();
    assert!(p.statements().is_empty());
    let whats: Vec<_> = p.items.iter().map(|i| (&i.what, &i.source)).collect();
    assert_eq!(
        whats,
        [
            (&Planned::Intent(Intent::LockWait(None)), &Source::Global),
            (&Planned::Intent(Intent::IdleDisconnect(None)), &Source::Global),
            (&Planned::Intent(Intent::TxIdleRollback(Some(crate::policy::TX_IDLE_ROLLBACK))), &Source::DefaultRules),
        ]
    );
}

#[test]
fn intents_say_whose_they_are() {
    let mut c = profile("postgres");
    c.policy = Some("prod".into());
    let rules = Policy { lock_wait: Some(Some(Duration::from_secs(5))), ..Policy::default() };
    let defaults = Defaults { lock_wait: None, idle_disconnect: Some(Duration::from_secs(600)) };
    let p = plan(&c, &rules, defaults, &[]).unwrap();
    assert_eq!(p.items[0].what, Planned::Intent(Intent::LockWait(Some(Duration::from_secs(5)))));
    assert_eq!(p.items[0].source, Source::Environment("prod".into()));
    assert_eq!(p.items[1].what, Planned::Intent(Intent::IdleDisconnect(Some(Duration::from_secs(600)))));
    assert_eq!(p.items[1].source, Source::Global);
}

#[test]
fn order_is_intents_then_preset_then_profile() {
    let mut c = profile("postgres");
    c.policy = Some("prod".into());
    c.session_sql = vec!["SET work_mem = '256MB'".into()];
    let p = plan(&c, &mapped(), Defaults::default(), &presets()).unwrap();
    assert_eq!(sql(&p), ["SET statement_timeout = '30s'", "SET work_mem = '64MB'", "SET work_mem = '256MB'"]);
    let by_env = Source::Preset { name: "reporting".into(), by: PickedBy::Environment(Some("prod".into())) };
    assert_eq!(p.statement_source(0), Some((&by_env, 1)));
    assert_eq!(p.statement_source(1), Some((&by_env, 2)));
    assert_eq!(p.statement_source(2), Some((&Source::Profile, 1)));
    assert_eq!(p.statement_source(3), None);
    // Each with its form behind a pooler.
    assert_eq!(p.statements()[1].per_transaction.as_deref(), Some("SET LOCAL work_mem = '64MB'"));
    // Intents first.
    assert!(matches!(p.items[0].what, Planned::Intent(_)));
}

#[test]
fn the_profiles_own_preset_replaces_the_environments() {
    let mut c = profile("postgres");
    c.session = SessionRef::Named("role".into());
    let p = plan(&c, &mapped(), Defaults::default(), &presets()).unwrap();
    assert_eq!(sql(&p), ["SET ROLE reporting"]);
    assert_eq!(p.statement_source(0), Some((&Source::Preset { name: "role".into(), by: PickedBy::Profile }, 1)));
    // An identity has no form for one transaction: refused behind a pooler, and said so.
    let item = p.items.iter().find(|i| matches!(i.what, Planned::Sql(_))).unwrap();
    assert_eq!(item.pooled, Some(OnPooler::Refused(NotLocal::Identity)));
    assert_eq!(p.statements()[0].per_transaction, None);
}

#[test]
fn none_skips_the_environments_preset_and_says_so() {
    let mut c = profile("postgres");
    c.session = SessionRef::Off;
    c.session_sql = vec!["SET work_mem = '1MB'".into()];
    let p = plan(&c, &mapped(), Defaults::default(), &presets()).unwrap();
    assert_eq!(sql(&p), ["SET work_mem = '1MB'"]);
    assert!(p.items.contains(&PlanItem {
        what: Planned::Skipped { preset: "reporting".into() },
        source: Source::Profile,
        pooled: None,
    }));
    // Nothing to skip without a mapping: no item.
    let p = plan(&c, &Policy::default(), Defaults::default(), &presets()).unwrap();
    assert!(!p.items.iter().any(|i| matches!(i.what, Planned::Skipped { .. })));
}

#[test]
fn only_own_statements_without_a_preset() {
    let mut c = profile("mysql");
    c.session_sql = vec!["SET SESSION group_concat_max_len = 4096".into()];
    let p = plan(&c, &Policy::default(), Defaults::default(), &[]).unwrap();
    assert_eq!(sql(&p), ["SET SESSION group_concat_max_len = 4096"]);
    // MySQL statements are never set per transaction.
    assert_eq!(p.items.last().unwrap().pooled, None);
}

#[test]
fn the_environment_maps_by_database() {
    let p = plan(&profile("mariadb"), &mapped(), Defaults::default(), &presets()).unwrap();
    assert_eq!(sql(&p), ["SET SESSION sql_mode = 'ANSI_QUOTES'"]);
}

#[test]
fn an_unknown_preset_is_an_error_never_none() {
    let mut c = profile("postgres");
    c.session = SessionRef::Named("gone".into());
    assert_eq!(
        plan(&c, &Policy::default(), Defaults::default(), &presets()),
        Err(SessionError::NotFound { preset: "gone".into(), by: PickedBy::Profile })
    );
    let rules = Policy {
        session: SessionMap { postgres: Some("gone".into()), mysql: None, sqlite: None, sqlserver: None },
        ..Policy::default()
    };
    assert_eq!(
        plan(&profile("postgres"), &rules, Defaults::default(), &presets()),
        Err(SessionError::NotFound { preset: "gone".into(), by: PickedBy::Environment(None) })
    );
}

#[test]
fn a_preset_of_the_other_database_is_an_error() {
    let mut c = profile("mysql");
    c.session = SessionRef::Named("reporting".into());
    assert_eq!(
        plan(&c, &Policy::default(), Defaults::default(), &presets()),
        Err(SessionError::WrongDbms {
            preset: "reporting".into(),
            by: PickedBy::Profile,
            dbms: Dbms::Postgres,
            driver: "mysql".into()
        })
    );
    // An environment's mapping pointing at the other database's preset too.
    let rules = Policy {
        session: SessionMap { postgres: Some("my_ro".into()), mysql: None, sqlite: None, sqlserver: None },
        ..Policy::default()
    };
    assert!(matches!(
        plan(&profile("postgres"), &rules, Defaults::default(), &presets()),
        Err(SessionError::WrongDbms { dbms: Dbms::MySql, .. })
    ));
}

#[test]
fn statements_are_checked_with_their_source_and_number() {
    let mut c = profile("postgres");
    c.session_sql = vec!["SET work_mem = '1MB'".into(), "SET search_path = a".into()];
    match plan(&c, &Policy::default(), Defaults::default(), &[]) {
        Err(SessionError::Statement {
            source: Source::Profile,
            index: 2,
            problem: SetProblem::AppOwned { .. },
            ..
        }) => {}
        other => panic!("{other:?}"),
    }
    let bad = SessionPreset::new("bad", Dbms::Postgres, vec!["DELETE FROM t".into()]);
    c.session = SessionRef::Named("bad".into());
    c.session_sql.clear();
    match plan(&c, &Policy::default(), Defaults::default(), std::slice::from_ref(&bad)) {
        Err(SessionError::Statement { source: Source::Preset { name, .. }, index: 1, problem, .. }) => {
            assert_eq!(name, "bad");
            assert_eq!(problem, SetProblem::NotSet);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(bad.problem(), Some((1, SetProblem::NotSet)));
}

#[test]
fn read_only_allows_only_safe_settings() {
    let rules = Policy { read_only: true, ..Policy::default() };
    let mut c = profile("postgres");
    c.session_sql = vec!["SET work_mem = '1MB'".into()];
    assert!(plan(&c, &rules, Defaults::default(), &[]).is_ok());
    c.session_sql = vec!["SET synchronous_commit = off".into()];
    assert_eq!(
        plan(&c, &rules, Defaults::default(), &[]),
        Err(SessionError::ReadOnly {
            source: Source::Profile,
            index: 1,
            statement: "SET synchronous_commit = off".into(),
            block: ReadOnlyBlock::Setting,
        })
    );
    // The same statement off read-only is fine.
    assert!(plan(&c, &Policy::default(), Defaults::default(), &[]).is_ok());
    // A lock wait limit is not a write: allowed on both databases.
    c.session_sql = vec!["SET lock_timeout = '3s'".into()];
    assert!(plan(&c, &rules, Defaults::default(), &[]).is_ok());
    let mut m = profile("mysql");
    m.session_sql = vec!["SET SESSION lock_wait_timeout = 3, innodb_lock_wait_timeout = 3".into()];
    assert!(plan(&m, &rules, Defaults::default(), &[]).is_ok());
    // A setting of an extension or a custom one, as row-level security policies read it.
    c.session_sql = vec!["SET app.tenant = '1'".into()];
    assert!(plan(&c, &rules, Defaults::default(), &[]).is_ok());
    let custom = SessionPreset::new("tenant", Dbms::Postgres, vec!["SET app.tenant = '1'".into()]);
    assert_eq!(custom.read_only_refused(), None);
    let idle = SessionPreset::new("idle", Dbms::MySql, vec!["SET SESSION wait_timeout = 600".into()]);
    assert_eq!(idle.read_only_refused(), Some((1, ReadOnlyBlock::Setting)));
}

/// A setting that asks before it runs when typed is refused in any environment, in a preset
/// and in the profile's own statements: start-up statements run without asking.
#[test]
fn settings_that_ask_when_typed_are_refused_everywhere() {
    let risky = SessionPreset::new("fk", Dbms::MySql, vec!["SET foreign_key_checks = 0".into()]);
    assert_eq!(risky.problem(), Some((1, SetProblem::Asks)));
    let mut m = profile("mysql");
    m.session_sql = vec!["SET sql_log_bin = 0".into()];
    for rules in [Policy::default(), Policy { read_only: true, ..Policy::default() }] {
        match plan(&m, &rules, Defaults::default(), &[]) {
            Err(SessionError::Statement { source: Source::Profile, index: 1, problem, .. }) => {
                assert_eq!(problem, SetProblem::Asks)
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn statements_split_and_join_as_a_field_shows_them() {
    let text = "SET a.b = 'x;y'; SET c.d = 1 ;; ";
    assert_eq!(split_statements(Dbms::Postgres, text), ["SET a.b = 'x;y'", "SET c.d = 1"]);
    assert_eq!(
        join_statements(Dbms::Postgres, &split_statements(Dbms::Postgres, text)),
        "SET a.b = 'x;y'; SET c.d = 1"
    );
    // A line comment would hide the statements after it on the field's one line: it goes.
    let file = ["SET a.b = 1 -- one".to_string(), "SET c.d = 2".to_string()];
    let field = join_statements(Dbms::Postgres, &file);
    assert_eq!(field, "SET a.b = 1; SET c.d = 2");
    assert_eq!(split_statements(Dbms::Postgres, &field), ["SET a.b = 1", "SET c.d = 2"]);
    assert_eq!(join_statements(Dbms::Postgres, &["SET a.b = 'x  y'\n  -- c\n".to_string()]), "SET a.b = 'x  y'");
    let my = ["SET @a = 1 # one".to_string(), "SET @b = '#'".to_string()];
    assert_eq!(split_statements(Dbms::MySql, &join_statements(Dbms::MySql, &my)), ["SET @a = 1", "SET @b = '#'"]);
    assert_eq!(split_statements(Dbms::MySql, "SET @a = \"q;\"; SET @b = 2"), ["SET @a = \"q;\"", "SET @b = 2"]);
}

#[test]
fn session_values_as_written() {
    assert_eq!(SessionRef::of("none"), SessionRef::Off);
    assert_eq!(SessionRef::of("x"), SessionRef::Named("x".into()));
    assert_eq!(SessionRef::Off.as_value(), Some("none"));
    assert_eq!(SessionRef::Inherit.as_value(), None);
    assert_eq!(crate::engine::expected("PG").preset(), Some(Dbms::Postgres));
    assert_eq!(crate::engine::expected("redis").preset(), None);
}

/// Who the session is: `SET ROLE` is on the read-only allowlist (every transaction stays
/// `READ ONLY` on the server whatever the role), `SET SESSION AUTHORIZATION` is not.
#[test]
fn read_only_takes_a_role_but_not_another_authorization() {
    let rules = Policy { read_only: true, ..Policy::default() };
    let mut c = profile("postgres");
    c.session_sql = vec!["SET ROLE reporting".into()];
    assert!(plan(&c, &rules, Defaults::default(), &[]).is_ok());
    c.session_sql = vec!["SET SESSION AUTHORIZATION reporting".into()];
    assert!(matches!(plan(&c, &rules, Defaults::default(), &[]), Err(SessionError::ReadOnly { .. })));
}

/// A statement that sets the lock wait overrides the intent: the plan says from where, and the
/// value the server then has as far as the app reads it.
#[test]
fn a_statement_that_sets_the_lock_wait_overrides_the_intent() {
    let secs = Duration::from_secs;
    let env = Policy { lock_wait: Some(Some(secs(5))), ..Policy::default() };
    let wait = |driver: &str, preset: &[&str], own: &[&str]| {
        let mut c = profile(driver);
        c.policy = Some("prod".into());
        c.session_sql = own.iter().map(|s| s.to_string()).collect();
        let dbms = crate::engine::expected(driver).preset().unwrap();
        let fast = SessionPreset::new("fast", dbms, preset.iter().map(|s| s.to_string()).collect());
        if !preset.is_empty() {
            c.session = SessionRef::Named("fast".into());
        }
        plan(&c, &env, Defaults::default(), std::slice::from_ref(&fast)).unwrap().lock_wait
    };
    let by_preset = Source::Preset { name: "fast".into(), by: PickedBy::Profile };
    let of = |source: &Source, wait: Wait| Some(LockWaitOverride { source: source.clone(), wait });
    // None: the intent holds.
    assert_eq!(wait("postgres", &["SET work_mem = '1MB'"], &[]), None);
    assert_eq!(wait("postgres", &["SET lock_timeout = '3s'"], &[]), of(&by_preset, Wait::Limit(secs(3))));
    let pg = [
        ("1500", Wait::Limit(Duration::from_millis(1500))),
        ("'500ms'", Wait::Limit(Duration::from_millis(500))),
        ("'2 min'", Wait::Limit(secs(120))),
        ("'1h'", Wait::Limit(secs(3600))),
        ("'1d'", Wait::Limit(secs(86_400))),
        ("0", Wait::NoLimit),
        ("'0'", Wait::NoLimit),
        ("DEFAULT", Wait::Unknown),
        ("'1.5s'", Wait::Unknown),
        ("'3S'", Wait::Unknown),
        ("'3us'", Wait::Unknown),
        ("' 3s'", Wait::Unknown),
        ("E'3s'", Wait::Unknown),
        ("'99999999999'", Wait::Unknown),
    ];
    for (value, want) in pg {
        let sql = format!("SET lock_timeout = {value}");
        assert_eq!(wait("postgres", &[], &[&sql]), of(&Source::Profile, want), "{sql}");
    }
    // A later statement wins, the profile's after the preset's; one of another setting changes
    // nothing.
    assert_eq!(
        wait("postgres", &["SET lock_timeout = '3s'"], &["SET lock_timeout = '4s'", "SET work_mem = '1MB'"]),
        of(&Source::Profile, Wait::Limit(secs(4)))
    );
    // MySQL: known when both limits are known and the same (the environment set both).
    let my = |preset: &[&str], own: &[&str]| wait("mysql", preset, own);
    let both = "SET SESSION lock_wait_timeout = 3, innodb_lock_wait_timeout = 3";
    assert_eq!(my(&[both], &[]), of(&by_preset, Wait::Limit(secs(3))));
    assert_eq!(my(&["SET innodb_lock_wait_timeout = 3"], &[]), of(&by_preset, Wait::Unknown));
    assert_eq!(
        my(&["SET innodb_lock_wait_timeout = 3"], &["SET @@session.lock_wait_timeout = 3"]),
        of(&Source::Profile, Wait::Limit(secs(3)))
    );
    // The environment's 5s on both: one set to 5 keeps them the same.
    assert_eq!(my(&["SET lock_wait_timeout = 5"], &[]), of(&by_preset, Wait::Limit(secs(5))));
    for odd in ["DEFAULT", "0", "'3'", "3.5", "@@global.lock_wait_timeout", "31536001"] {
        let sql = format!("SET lock_wait_timeout = {odd}, innodb_lock_wait_timeout = 3");
        assert_eq!(my(&[], &[&sql]), of(&Source::Profile, Wait::Unknown), "{sql}");
    }
    // MySQL's statement time limit is not a lock wait.
    assert_eq!(my(&["SET SESSION max_execution_time = 1000"], &[]), None);
    // Without a limit of the environment's (the server's own), MySQL's other limit is not known.
    let mut c = profile("mysql");
    c.session_sql = vec!["SET lock_wait_timeout = 3".into()];
    let p = plan(&c, &Policy::default(), Defaults::default(), &[]).unwrap();
    assert_eq!(p.lock_wait, of(&Source::Profile, Wait::Unknown));
    // PostgreSQL has one: known.
    let mut c = profile("postgres");
    c.session_sql = vec!["SET lock_timeout = '3s'".into()];
    let p = plan(&c, &Policy::default(), Defaults::default(), &[]).unwrap();
    assert_eq!(p.lock_wait, of(&Source::Profile, Wait::Limit(secs(3))));
}

/// A lock statement not sent behind a pooler (no form for one transaction) still runs on a
/// direct connection: its value is known when both ways end the same, else not known.
#[test]
fn a_lock_wait_not_sent_behind_a_pooler_is_known_only_when_both_ways_agree() {
    let secs = Duration::from_secs;
    let refused = OnPooler::Refused(NotLocal::Form);
    let wait = |value: &str, pooled: Option<&OnPooler>| {
        let mut w = LockWaits::new(Dbms::Postgres, Some(secs(5)));
        w.set(&Source::Profile, &[("lock_timeout".into(), value.into())], pooled);
        w.overridden().map(|o| o.wait)
    };
    assert_eq!(wait("'3s'", Some(&refused)), Some(Wait::Unknown), "3s direct, 5s behind a pooler");
    assert_eq!(wait("'5s'", Some(&refused)), Some(Wait::Limit(secs(5))), "5s either way");
    let sent = OnPooler::PerTransaction("SET LOCAL lock_timeout = '3s'".into());
    assert_eq!(wait("'3s'", Some(&sent)), Some(Wait::Limit(secs(3))));
    assert_eq!(wait("'3s'", None), Some(Wait::Limit(secs(3))));
}

/// A statement that sets the server's idle limit overrides the environment's `idle_disconnect`
/// (PostgreSQL's `idle_session_timeout`, MySQL's `wait_timeout`); PostgreSQL's is not sent
/// behind a pooler, where the environment's limit stays.
#[test]
fn the_servers_idle_limit_overrides_the_idle_disconnect() {
    let secs = Duration::from_secs;
    let rules = Policy { idle_disconnect: Some(Some(secs(300))), ..Policy::default() };
    let idle = |driver: &str, preset: Option<&str>, own: &[&str]| {
        let dbms = crate::engine::expected(driver).preset().unwrap();
        let mut c = profile(driver);
        c.policy = Some("prod".into());
        c.session = preset.map_or(SessionRef::Inherit, |_| SessionRef::Named("p".into()));
        c.session_sql = own.iter().map(|s| s.to_string()).collect();
        let presets: Vec<_> = preset.map(|s| SessionPreset::new("p", dbms, vec![s.into()])).into_iter().collect();
        plan(&c, &rules, Defaults::default(), &presets).unwrap().idle
    };
    // PostgreSQL's statement is not sent behind a pooler (`pooled` is the environment's limit);
    // MySQL has no pooler, the same either way.
    let of =
        |source: Source, direct: Wait, pooled: Wait| Some(IdleOverride { source, direct, pooled, pooled_set: false });
    let set =
        |source: Source, direct: Wait, pooled: Wait| Some(IdleOverride { source, direct, pooled, pooled_set: true });
    let env = Wait::Limit(secs(300));
    let by_preset = Source::Preset { name: "p".into(), by: PickedBy::Profile };
    assert_eq!(idle("postgres", None, &[]), None);
    assert_eq!(idle("postgres", None, &["SET lock_timeout = '3s'"]), None);
    assert_eq!(
        idle("postgres", Some("SET idle_session_timeout = '10min'"), &[]),
        of(by_preset.clone(), Wait::Limit(secs(600)), env)
    );
    assert_eq!(idle("postgres", None, &["SET idle_session_timeout = 0"]), of(Source::Profile, Wait::NoLimit, env));
    assert_eq!(
        idle("postgres", None, &["SET idle_session_timeout TO DEFAULT"]),
        of(Source::Profile, Wait::Unknown, env)
    );
    // The profile's own statement comes after the preset's: it wins.
    assert_eq!(
        idle("postgres", Some("SET idle_session_timeout = '10min'"), &["SET idle_session_timeout = 60000"]),
        of(Source::Profile, Wait::Limit(secs(60)), env)
    );
    // MySQL has no pooler: the same either way.
    let ten = Wait::Limit(secs(600));
    assert_eq!(idle("mysql", Some("SET SESSION wait_timeout = 600"), &[]), set(by_preset, ten, ten));
    assert_eq!(
        idle("mysql", None, &["SET SESSION lock_wait_timeout = 3, wait_timeout = 600"]),
        set(Source::Profile, ten, ten)
    );
    // Without an environment's limit the app never closes for being idle: that stays behind a
    // pooler.
    let mut c = profile("postgres");
    c.session_sql = vec!["SET idle_session_timeout = '1h'".into()];
    let p = plan(&c, &Policy::default(), Defaults::default(), &[]).unwrap();
    assert_eq!(p.idle, of(Source::Profile, Wait::Limit(secs(3600)), Wait::NoLimit));
}

/// A line comment another kind of database may read otherwise stays in the field, with the line
/// break that ends it: one that holds an executable comment, and `--` with no blank after it.
#[test]
fn line_comments_another_database_may_read_stay_in_the_field() {
    for dbms in [Dbms::Postgres, Dbms::MySql] {
        for one in ["SET @a = 5--1", "SET @a = 1 -- x /*M! , @b = 2 */"] {
            assert_eq!(join_statements(dbms, &[one.to_string()]), one, "{dbms:?}");
        }
        let two = ["SET a.b = 1 -- x /*! y */\n, c.d = 2".to_string(), "SET e.f = 3".to_string()];
        assert_eq!(join_statements(dbms, &two), "SET a.b = 1 -- x /*! y */\n, c.d = 2; SET e.f = 3", "{dbms:?}");
    }
    assert_eq!(
        join_statements(Dbms::Postgres, &["SET a.b = 5--1\n, c.d = 2".to_string()]),
        "SET a.b = 5--1\n, c.d = 2"
    );
    let my = ["SET @a = 1 # /*M! , @b = 2 */\n, @c = 3".to_string()];
    assert_eq!(join_statements(Dbms::MySql, &my), "SET @a = 1 # /*M! , @b = 2 */\n, @c = 3");
    // Other line comments go as before.
    assert_eq!(join_statements(Dbms::Postgres, &["SET a.b = 1 -- one".to_string()]), "SET a.b = 1");
}

/// A statement that ends in a line comment the field keeps keeps its line break when another
/// statement follows it: the field splits into the same statements again.
#[test]
fn a_kept_line_comment_at_a_statements_end_keeps_its_line_break_before_the_next() {
    for dbms in [Dbms::Postgres, Dbms::MySql] {
        let sql = ["SET @a = 1 -- /*! note */".to_string(), "SET @b = 2".to_string()];
        let field = join_statements(dbms, &sql);
        assert_eq!(field, "SET @a = 1 -- /*! note */\n; SET @b = 2", "{dbms:?}");
        assert_eq!(split_statements(dbms, &field), sql, "{dbms:?}");
    }
    let sql = ["SET a.b = 5--1".to_string(), "SET c.d = 2".to_string()];
    assert_eq!(join_statements(Dbms::Postgres, &sql), "SET a.b = 5--1\n; SET c.d = 2");
    // The last statement ends without one.
    assert_eq!(join_statements(Dbms::Postgres, &["SET a.b = 5--1".to_string()]), "SET a.b = 5--1");
}

/// The language a preset's statements are checked in: its family's first engine's.
#[test]
fn a_preset_family_reads_its_first_engines_language() {
    use crate::sql::dialect::{Dialect, Language, MySqlMode};
    let got: Vec<(Dbms, Language)> = Dbms::ALL.iter().map(|d| (*d, d.language())).collect();
    assert_eq!(
        got,
        [
            (Dbms::Postgres, Language::Sql(Dialect::Postgres)),
            (Dbms::MySql, Language::Sql(Dialect::MySql(MySqlMode::default()))),
            (Dbms::Sqlite, Language::Sql(Dialect::Sqlite)),
            (Dbms::SqlServer, Language::Sql(Dialect::Mssql)),
        ]
    );
}

/// What each setting name and value of a statement sets of the server's idle limit and of the
/// lock wait limits on both families, on a direct connection and behind a pooler (sent there per
/// transaction, or not sent), one line per case.
fn preset_setting_reads() -> String {
    use std::fmt::Write as _;
    let names = [
        "idle_session_timeout",
        "lock_timeout",
        "wait_timeout",
        "lock_wait_timeout",
        "innodb_lock_wait_timeout",
        "statement_timeout",
    ];
    let values = ["0", "3", "'3s'", "'1.5s'", "31536001"];
    let pooled =
        [None, Some(OnPooler::PerTransaction("SET LOCAL x = 1".into())), Some(OnPooler::Refused(NotLocal::Form))];
    let mut out = String::new();
    for dbms in Dbms::ALL {
        for name in names {
            for value in values {
                for p in &pooled {
                    let settings = [(name.to_string(), value.to_string())];
                    let mut idle = IdleLimits::new(dbms, Some(Duration::from_secs(600)));
                    idle.set(&Source::Global, &settings, p.as_ref());
                    let mut waits = LockWaits::new(dbms, Some(Duration::from_secs(5)));
                    waits.set(&Source::Global, &settings, p.as_ref());
                    let p = p
                        .as_ref()
                        .map(|p| if matches!(p, OnPooler::Refused(_)) { "refused" } else { "per transaction" });
                    let _ = writeln!(
                        out,
                        "{} {name} = {value} {p:?}: idle {:?}, lock waits {:?}",
                        dbms.as_str(),
                        idle.overridden().map(|o| (o.direct, o.pooled, o.pooled_set)),
                        waits.overridden().map(|o| o.wait),
                    );
                }
            }
        }
    }
    out
}

/// Each preset setting reads as recorded (`session/preset_settings.txt`).
#[test]
fn every_preset_setting_reads_as_today() {
    let got = preset_setting_reads();
    let want = include_str!("preset_settings.txt");
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    for (n, (got, want)) in got.iter().zip(&want).enumerate() {
        assert_eq!(got, want, "line {}", n + 1);
    }
    assert_eq!(got.len(), want.len());
}
