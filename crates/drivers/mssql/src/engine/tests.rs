use super::*;

#[test]
fn the_product_version_is_its_first_three_numbers() {
    let v = |a, b, c| Some(Version::new(a, b, c));
    let table = [
        ("16.0.4135.4", v(16, 0, 4135)),
        ("17.0.1000.7", v(17, 0, 1000)),
        ("14.0.1000.169", v(14, 0, 1000)),
        ("13.0.5026.0", v(13, 0, 5026)),
        ("12.0.2000", v(12, 0, 2000)),
        ("16.0", None),
        ("16.0.4135.4.1", None),
        ("16.0.4135.x", None),
        ("16.0.4135.", None),
        ("16..4135.4", None),
        ("v16.0.4135.4", None),
        ("", None),
    ];
    for (text, want) in table {
        assert_eq!(product_version(text), want, "{text:?}");
    }
}

#[test]
fn azure_sql_database_and_managed_instance_are_azures() {
    let provider = |e| facts_of(Some("16.0.4135.4"), e, None, None).provider;
    for (edition, want) in [
        (Some(2), Fact::Known(Provider::Standard)),
        (Some(3), Fact::Known(Provider::Standard)),
        (Some(4), Fact::Known(Provider::Standard)),
        (Some(5), Fact::Known(Provider::AzureDatabase)),
        (Some(8), Fact::Known(Provider::AzureDatabase)),
        (None, Fact::Unknown(Why::NotChecked)),
    ] {
        assert_eq!(provider(edition), want, "{edition:?}");
    }
}

#[test]
fn the_facts_say_what_the_server_answered() {
    let f = facts_of(Some("16.0.4135.4"), Some(3), Some("Developer Edition (64-bit)".into()), Some(true));
    assert_eq!(f.engine(), EngineId::SqlServer);
    assert_eq!(f.version, Fact::Known(Version::new(16, 0, 4135)));
    assert_eq!(f.version_text.as_deref(), Some("16.0.4135.4"));
    assert_eq!(f.topology, Fact::Known(Topology::Direct));
    let EngineFacts::SqlServer(m) = &f.detail else { panic!("{f:?}") };
    assert_eq!((m.edition.as_deref(), m.engine_edition), (Some("Developer Edition (64-bit)"), Some(3)));
    let unread = facts_of(None, None, None, None);
    assert_eq!(unread.version, Fact::Unknown(Why::VersionUnknown));
    assert_eq!(identity(&f), PingIdentity { engine: Fact::Known(EngineId::SqlServer), version: f.version.clone() });
}

#[test]
fn a_server_before_sql_server_2017_is_refused() {
    let at = |v: &str| supported(&facts_of(Some(v), Some(3), None, None));
    assert_eq!(
        at("13.0.5026.0"),
        Err(DbError::VersionUnsupported {
            server: "SQL Server 13.0.5026.0".into(),
            needed: "SQL Server 2017 (14.0)".into()
        })
    );
    assert_eq!(at("14.0.1000.169"), Ok(()));
    assert_eq!(at("17.0.1000.7"), Ok(()));
    // Azure SQL Database and Managed Instance report 12.0 whatever engine they run.
    for azure in [5, 8] {
        assert_eq!(supported(&facts_of(Some("12.0.2000.8"), Some(azure), None, None)), Ok(()), "{azure}");
    }
    assert!(supported(&facts_of(Some("12.0.2000.8"), Some(3), None, None)).is_err());
    // A version that is not known is let through.
    assert_eq!(supported(&facts_of(Some("next"), Some(3), None, None)), Ok(()));
}

#[test]
fn the_version_line_is_its_first_line() {
    let line = "Microsoft SQL Server 2022 (RTM-CU14) (KB5038325) - 16.0.4135.4 (X64) \n\tJul 10 2024 14:09:09 \n";
    assert_eq!(first_line(line), "Microsoft SQL Server 2022 (RTM-CU14) (KB5038325) - 16.0.4135.4 (X64)");
    assert_eq!(first_line(""), "");
}

#[test]
fn the_query_for_a_session_needs_its_login_time_and_the_right_to_see_others() {
    let sql =
        "SELECT COUNT(*) FROM sys.dm_exec_sessions WHERE session_id = 57 AND login_time = '2026-01-02T03:04:05.677'";
    let login = Some("2026-01-02T03:04:05.677");
    assert_eq!(session_there(Some(57), login, Some(1)).as_deref(), Some(sql));
    assert_eq!(session_there(Some(57), login, Some(0)), None, "it would find no session but its own");
    assert_eq!(session_there(Some(57), login, None), None);
    assert_eq!(session_there(Some(57), None, Some(1)), None);
}
