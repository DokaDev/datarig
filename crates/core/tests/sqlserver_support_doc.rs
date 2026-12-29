//! The docs site's SQL Server page (`docs/site/src/guide/sqlserver.md`) lists what datarig does
//! on SQL Server. Each row a rule group of SQL Server's engine decides says `Yes` or `No` as that
//! group does, and the page has a row for every group: a group that changes without the page
//! fails here, and so does a group added to the engine without a row.

use datarig_core::driver::SessionRole;
use datarig_core::engine::{
    EngineFacts, EngineId, EngineSpec, Fact, MonitorRules, MssqlFacts, OpenVerdict, PlanRules, ReadOnlyProof,
    ServerFacts, Topology, Why,
};

/// The page's text.
fn page() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/site/src/guide/sqlserver.md");
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The rows of the page's support table: what, and its first word (`Yes`, `No`, `Partly`).
fn rows() -> Vec<(String, String)> {
    // The support table alone: the one under its heading (the page has other tables).
    let page = page();
    let (_, table) = page.split_once("## What datarig does on SQL Server").expect("the support table's heading");
    table
        .lines()
        .skip_while(|l| !l.starts_with('|'))
        .take_while(|l| l.starts_with('|'))
        .filter(|l| !l.starts_with("|-") && !l.starts_with("| What"))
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

/// A SQL Server server whose version is not known.
fn server() -> ServerFacts {
    ServerFacts {
        version: Fact::Unknown(Why::VersionUnknown),
        version_text: None,
        provider: Fact::Unknown(Why::NotChecked),
        topology: Fact::Known(Topology::Direct),
        detail: EngineFacts::SqlServer(MssqlFacts::default()),
    }
}

/// `Yes` where the engine's plans estimate a statement's rows.
fn estimates(plan: &Fact<&'static dyn PlanRules>) -> &'static str {
    let Fact::Known(rules) = plan else { return "No" };
    match rules.format(&server()) {
        Fact::Known(f) if f.estimates() => "Yes",
        _ => "No",
    }
}

/// `Yes` for a monitor that does all the others do, `Partly` where it does not cancel a statement
/// or read replication.
fn monitors(monitor: &Fact<&'static dyn MonitorRules>) -> &'static str {
    match monitor {
        Fact::Known(r) if !r.cancels() || !r.terms().reads_replication => "Partly",
        other => says("monitor", other),
    }
}

#[test]
fn the_sqlserver_page_says_what_its_engine_does() {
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
        tx,
        session,
        cancel,
        values: _,
        export,
        edit,
        catalogue: _,
        ddl,
        sort: _,
        filter,
        plan,
        monitor,
    } = EngineId::SqlServer.spec();
    // A read-only profile opens where its query session does, whatever the connection proved.
    let read_only = match session.read_only_open(SessionRole::Query, ReadOnlyProof::Confirmed) {
        OpenVerdict::Refused(_) => "No",
        _ => "Yes",
    };
    let groups = [
        ("Read-only profiles", read_only),
        ("Filter a table", says("filter", filter)),
        ("Export", says("export", export)),
        ("Edit and apply", says("edit", edit)),
        ("Manual commit", says("manual commit", &tx.manual_commit())),
        ("Show and open DDL", says("ddl", ddl)),
        ("Query plans", says("plan", plan)),
        // What the engine's plan format says of its estimates.
        ("Row estimates", estimates(plan)),
        ("Cancel a running statement", says("cancel", &cancel.server_cancel(&server()))),
        ("Server monitor", monitors(monitor)),
    ];
    let rows = rows();
    for (what, want) in groups {
        let row = rows.iter().find(|(w, _)| w == what).unwrap_or_else(|| panic!("no row {what:?} in {rows:?}"));
        assert_eq!(row.1, want, "{what}");
    }
}

/// The rows no group decides are there too, each with a plain answer.
#[test]
fn the_sqlserver_page_lists_every_row() {
    let rows = rows();
    let what: Vec<&str> = rows.iter().map(|(w, _)| w.as_str()).collect();
    for want in [
        "Connect",
        "Sign in",
        "Databases",
        "Read-only profiles",
        "Read tables and run statements",
        "Several result sets",
        "Filter a table",
        "Export",
        "Copy as SQL",
        "Edit and apply",
        "Manual commit",
        "Show and open DDL",
        "Query plans",
        "Row estimates",
        "Startup SQL",
        "Cancel a running statement",
        "Server monitor",
    ] {
        assert!(what.contains(&want), "{want:?} not in {what:?}");
    }
    for (w, word) in &rows {
        assert!(["Yes", "No", "Partly"].contains(&word.as_str()), "{w}: {word:?}");
    }
}
