//! The docs site's MariaDB page (`docs/site/src/guide/mariadb.md`) lists what datarig does on
//! MariaDB. Each row a rule group of MariaDB's engine decides says `Yes` or `No` as that group
//! does, and the page has a row for every group: a group that changes without the page fails
//! here, and so does a group added to the engine without a row.

use datarig_core::engine::{EngineId, EngineSpec, Fact};

/// The page's text.
fn page() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/site/src/guide/mariadb.md");
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The rows of the page's support table: what, and its first word (`Yes`, `No`, `Partly`).
fn rows() -> Vec<(String, String)> {
    page()
        .lines()
        .filter(|l| l.starts_with('|') && !l.starts_with("|-") && !l.starts_with("| What"))
        .map(|l| {
            let cells: Vec<&str> = l.trim_matches('|').split('|').map(str::trim).collect();
            let word = cells[1].split([' ', ',', ':']).next().unwrap_or_default();
            (cells[0].to_string(), word.to_string())
        })
        .collect()
}

/// What a row says of a group: `Yes` where the engine has it, `No` where it says it has not.
fn says<T>(group: &str, f: &Fact<T>) -> &'static str {
    match f {
        Fact::Known(_) => "Yes",
        Fact::No(_) => "No",
        Fact::Unknown(why) => panic!("{group}: the engine does not say ({why:?}); the page cannot either"),
    }
}

#[test]
fn the_mariadb_page_says_what_its_engine_does() {
    // Every field named: a group added to the engine fails to compile here until the page has
    // its row.
    let EngineSpec {
        id: _,
        key: _,
        aliases: _,
        family: _,
        url_schemes: _,
        transport: _,
        preset_key: _,
        form_key: _,
        hierarchy: _,
        language: _,
        form: _,
        text: _,
        risk: _,
        tx: _,
        session: _,
        cancel: _,
        values: _,
        export,
        edit,
        catalogue: _,
        ddl,
        sort: _,
        filter,
        plan,
        monitor,
    } = EngineId::MariaDb.spec();
    let groups = [
        ("Filter a table", says("filter", filter)),
        ("Export", says("export", export)),
        ("Edit and apply", says("edit", edit)),
        ("Show and open DDL", says("ddl", ddl)),
        ("Query plans", says("plan", plan)),
        ("Server monitor", says("monitor", monitor)),
    ];
    let rows = rows();
    for (what, want) in groups {
        let row = rows.iter().find(|(w, _)| w == what).unwrap_or_else(|| panic!("no row {what:?} in {rows:?}"));
        assert_eq!(row.1, want, "{what}");
    }
}

/// The rows no group decides are there too, each with a plain answer.
#[test]
fn the_mariadb_page_lists_every_row() {
    let rows = rows();
    let what: Vec<&str> = rows.iter().map(|(w, _)| w.as_str()).collect();
    for want in [
        "Connect",
        "Read tables and run statements",
        "Filter a table",
        "Export",
        "Copy as SQL",
        "Edit and apply",
        "Show and open DDL",
        "Query plans",
        "Row estimates",
        "JSON columns",
        "Invisible columns",
        "Cancel a running statement",
        "Server monitor",
        "Cancel or end sessions from the monitor",
    ] {
        assert!(what.contains(&want), "{want:?} not in {what:?}");
    }
    for (w, word) in &rows {
        assert!(["Yes", "No", "Partly"].contains(&word.as_str()), "{w}: {word:?}");
    }
}

/// The monitor's row for cancelling and ending sessions says what MariaDB's monitor rules say
/// of a MariaDB server: `No` while they refuse every action (`MonitorRules::acts`).
#[test]
fn the_mariadb_page_says_whether_the_monitor_acts() {
    use datarig_core::monitor::{Flavour, MariaDbMonitor, MonitorFormat, Readable};
    let Fact::Known(rules) = &EngineId::MariaDb.spec().monitor else { panic!("MariaDB has monitor rules") };
    let format = MonitorFormat::MariaDb(MariaDbMonitor {
        version: 110413,
        performance_schema: true,
        user: "root".into(),
        process: Readable::Yes,
        innodb_trx: Readable::Yes,
        metadata_locks: Readable::Yes,
        statements: Readable::Yes,
        threads: Readable::Yes,
        unconfirmed: false,
        flavour: Flavour::Standard,
    });
    let want = if rules.acts(&format).is_ok() { "Yes" } else { "No" };
    let rows = rows();
    let row = rows.iter().find(|(w, _)| w == "Cancel or end sessions from the monitor").expect("the row");
    assert_eq!(row.1, want);
}
