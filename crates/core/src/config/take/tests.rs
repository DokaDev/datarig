use super::*;
use crate::config::{Profiles, Settings};

const FILE: &str = r#"version = 2
lock_wait = "30s"

[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01"
name = "orders"
driver = "postgres"
host = "db"
port = 5432
policy = "prod"
tunnel = "hop"

[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c02"
name = "stock"
host = "db"
policy = "prod"

[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c03"
name = "plain"
host = "db"

[policy.default]
confirm = "writes"

# The live ones.
[policy.prod]
read_only = true
startup = { postgres = "mine" }

[policy.dev]
confirm = "destructive"

[tunnels.hop]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c04"
host = "bastion"
user = "me"
auth = "agent"

[startup.mine]
dbms = "postgres"
sql = ["set x = 1"]
"#;

fn view(text: &str) -> View {
    View::of(text).unwrap_or_else(|e| panic!("{e:?}\n{text}"))
}

fn offered(now: &str) -> Option<Offer> {
    let known = view(FILE);
    offer(&known, &view(now), &known.here(0))
}

fn with(from: &str, to: &str) -> String {
    assert!(FILE.contains(from), "{from}");
    FILE.replacen(from, to, 1)
}

fn row(key: &str, here: &str, there: &str, looser: bool) -> Row {
    Row { key: key.into(), values: Values::Shown(here.into(), there.into()), looser }
}

fn names(o: &Offer) -> Vec<String> {
    let c = part::read(FILE).unwrap().config;
    o.others.iter().map(|id| c.connections.iter().find(|c| c.id == *id).unwrap().name.clone()).collect()
}

#[test]
fn another_port_takes_only_the_connection() {
    let o = offered(&with("port = 5432", "port = 6432")).unwrap();
    assert_eq!(o.rows, [row("port", "5432", "6432", false)]);
    assert!(o.others.is_empty());
    assert_eq!(o.then, with("port = 5432", "port = 6432"), "and nothing else of the file");
}

/// Somebody changed more than what is taken: that stays unknown here, and is told at the next save.
#[test]
fn what_is_not_of_the_connection_is_left_out() {
    let now =
        with("port = 5432", "port = 6432").replace("name = \"stock\"\nhost = \"db\"", "name = \"stock\"\nhost = \"x\"");
    let o = offered(&now).unwrap();
    assert_eq!(o.then, with("port = 5432", "port = 6432"));
}

#[test]
fn an_environment_is_taken_whole_and_the_others_on_it_are_named() {
    let now = with("read_only = true", "read_only = true\ncommit = \"manual\"\nlock_wait = \"5m\"");
    let o = offered(&now).unwrap();
    assert_eq!(
        o.rows,
        [row("policy.prod.lock_wait", "30s", "5m", true), row("policy.prod.commit", "auto", "manual", false)]
    );
    assert_eq!(names(&o), ["stock"]);
    assert_eq!(o.then, now);
}

/// Nobody wrote anything of functions: that read-only comes says it.
#[test]
fn what_read_only_allows_is_said_only_when_something_is() {
    let of = |rules: &str| {
        let known = view(&with("read_only = true\n", ""));
        offer(&known, &view(&with("read_only = true", rules)), &known.here(0)).unwrap().rows
    };
    assert_eq!(of("read_only = true"), [row("policy.prod.read_only", "false", "true", false)]);
    let all = of("read_only = true\nread_only_functions = [\"f\", \"g\"]");
    assert_eq!(all[1..], [row("policy.prod.read_only_functions", "", "f, g", false)]);
}

#[test]
fn another_environment_shows_what_it_allows_more_first() {
    let o = offered(&with("policy = \"prod\"", "policy = \"dev\"").replacen("port = 5432", "port = 1", 1)).unwrap();
    assert!(o.others.is_empty());
    assert_eq!(o.rows[0], row("policy.dev.read_only", "true", "false", true));
    assert!(o.rows.contains(&row("policy", "prod", "dev", false)) && o.rows.contains(&row("port", "5432", "1", false)));
    assert!(o.rows.iter().any(|r| r.values == Values::Hidden && r.key.contains("startup")), "{:?}", o.rows);
}

/// The host is always seen, and a protection that goes.
#[test]
fn a_tunnel_that_goes_or_is_another_one_and_a_weaker_tls_are_said() {
    let o = offered(&with("tunnel = \"hop\"\n", "")).unwrap();
    assert_eq!(o.rows, [row("tunnel", "tunnel", "direct", true)]);
    let o = offered(&with("bastion", "elsewhere")).unwrap();
    assert_eq!(o.rows, [row("tunnels.hop.host", "bastion", "elsewhere", false)]);
    let tls = with("port = 5432", "port = 5432\nsslmode = \"verify-full\"");
    let known = view(&tls);
    let o = offer(&known, &view(&with("port = 5432", "port = 5432\nsslmode = \"prefer\"")), &known.here(0)).unwrap();
    assert_eq!(o.rows, [row("sslmode", "verify-full", "prefer", true)]);
    // Also one that lacks its file, and so never connected.
    let known = view(&with("port = 5432", "port = 5432\nsslmode = \"verify-ca\""));
    let o = offer(&known, &view(&with("port = 5432", "port = 5432\nsslmode = \"disable\"")), &known.here(0)).unwrap();
    assert_eq!(o.rows, [row("sslmode", "verify-ca", "disable", true)]);
}

#[test]
fn another_name_is_said() {
    let o = offered(&with("name = \"orders\"", "name = \"live\"").replace("port = 5432", "port = 1")).unwrap();
    assert_eq!(o.rows, [row("name", "orders", "live", false), row("port", "5432", "1", false)]);
}

/// A tunnel that was made anew under the name of the old one is told by its id. Without one it could not
/// be told from the old one, which would be used in its place.
#[test]
fn a_new_tunnel_of_the_same_name_is_taken_with_its_id() {
    let (old, new) = ("0d1f6a7b2c04", "0d1f6a7b2c09");
    let now = with("bastion", "elsewhere").replace(old, new);
    let o = offered(&now).unwrap();
    assert_eq!(o.rows, [row("tunnels.hop.host", "bastion", "elsewhere", false)]);
    assert!(o.then == now && o.tunnel.unwrap().to_string().ends_with(new));
    let line = |id: &str| format!("id = \"8f0c6d1e-2b4a-4c1e-9a53-{id}\"\n");
    assert_eq!(offered(&now.replace(&line(new), "")), None);
    // It never had one, and is as it was.
    let known = view(&FILE.replace(&line(old), ""));
    let o = offer(&known, &view(&known.text.replace("port = 5432", "port = 1")), &known.here(0)).unwrap();
    assert_eq!((o.rows, o.tunnel), (vec![row("port", "5432", "1", false)], None));
}

#[test]
fn a_renamed_item_comes_along_unless_another_one_needs_the_old_name() {
    let renamed = |t: &str| {
        t.replace("tunnels.hop]", "tunnels.jump]")
            .replace("tunnel = \"hop\"", "tunnel = \"jump\"")
            .replace("port = 5432", "port = 1")
    };
    let o = offered(&renamed(FILE)).unwrap();
    assert_eq!(o.rows, [row("port", "5432", "1", false)]);
    assert!(o.then.contains("[tunnels.jump]") && !o.then.contains("[tunnels.hop]"));
    let two = with("name = \"plain\"", "name = \"plain\"\ntunnel = \"hop\"");
    let known = view(&two);
    assert_eq!(
        offer(
            &known,
            &view(&renamed(&two).replacen("tunnel = \"jump\"\n\n[policy", "tunnel = \"hop\"\n\n[policy", 1)),
            &known.here(0)
        ),
        None
    );
}

#[test]
fn there_is_no_offer_for_what_all_go_by_or_what_is_not_known() {
    for (from, to) in [
        // Another one's rules, and not this one's.
        ("lock_wait = \"30s\"", "lock_wait = \"1s\""),
        ("read_only = true", "read_only = true\nmask = true\ncommit = \"manual\""),
        ("port = 5432", "port = 1\nlater = 2"),
        ("id = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01\"\n", ""),
    ] {
        assert_eq!(offered(&with(from, to)), None, "{to}");
    }
    let known = view(FILE);
    let now = view(&with("confirm = \"writes\"", "confirm = \"writes\"\nread_only = true"));
    assert_eq!(offer(&known, &now, &known.here(2)), None, "the default rules");
}

/// A password never shows, and a host that cannot be shown is no offer.
#[test]
fn a_dsn_shows_its_servers_and_no_password() {
    let of = |dsn: &str| {
        format!(
            "version = 2\n[[connections]]\nid = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01\"\nname = \"x\"\ndsn = \"{dsn}\"\n"
        )
    };
    let o = |a: &str, b: &str| {
        let known = view(&of(a));
        offer(&known, &view(&of(b)), &known.here(0))
    };
    let got =
        o("postgres://u:hunter2@a,b/d?application_name=x", "postgres://u:hunter2@a,evil/d?application_name=x").unwrap();
    assert_eq!(
        got.rows,
        [row("dsn", "postgres://u@a,b/d application_name=x", "postgres://u@a,evil/d application_name=x", false)]
    );
    let got = o("host=a user=u password=hunter2", "host=evil user=u password=hunter2").unwrap();
    assert!(!format!("{got:?}").contains("hunter2"));
    assert!(matches!(&got.rows[0].values, Values::Shown(_, b) if b.contains("evil")));
    // SQL Server's too.
    let got = o("sqlserver://sa:hunter2@h1:1433/d?encrypt=true", "sqlserver://sa:hunter2@h2:1433/d?encrypt=true");
    let shown = |h: &str| format!("sqlserver://sa@{h}:1433/d encrypt=true");
    assert_eq!(got.unwrap().rows, [row("dsn", &shown("h1"), &shown("h2"), false)]);
    // Written in another way, or left out.
    for from in [
        "postgres://u@HOST/d?pass%77ord=hunter2&application_name=x",
        "postgres://u@HOST/d?PASSWORD=hunter2",
        "mssql://sa@HOST/d?pwd=hunter2",
        "host=HOST PASSWORD=hunter2",
    ] {
        let got = o(&from.replace("HOST", "a"), &from.replace("HOST", "evil")).unwrap();
        let Values::Shown(_, there) = &got.rows[0].values else { panic!("{got:?}") };
        assert!(there.contains("evil") && !format!("{got:?}").contains("hunter2"), "{got:?}");
    }
    // Where a password is cannot be told for certain.
    for from in [
        "postgres://u:hun/ter2@HOST/d?application_name=x",
        "postgres://u:1/hunter2@HOST/d?application_name=x",
        "postgres://u:1?hunter2@HOST/d",
        "postgres://u:hunter2@x@HOST/d?application_name=x",
        "postgres://u%3Ahunter2@HOST/d?application_name=x",
        "postgres://hunter2:x,HOST/d",
        "postgres://u@HOST/d?key=hunter2",
        "host=HOST secret=hunter2",
        "sqlserver:/sa:hunter2@HOST/d",
    ] {
        assert_eq!(o(&from.replace("HOST", "a"), &from.replace("HOST", "evil")), None, "{from}");
    }
}

/// What was written after a user, or pasted into another field, may be a password: the question leaves it out,
/// and there is none when it is in the field for a server.
#[test]
fn a_field_with_more_in_it_than_its_value_is_not_shown() {
    let port = "port = 5432";
    for line in [
        "user = \"app:hunter2\"",
        "database = \"d;password=hunter2\"",
        "sslrootcert = \"ca.pem;pwd=hunter2\"",
        "sslcert = \"postgres://u:hunter2@h/d\"",
    ] {
        let rows = offered(&with(port, &format!("{port}\n{line}"))).unwrap().rows;
        assert!(rows.iter().any(|r| line.starts_with(&r.key) && r.values == Values::Hidden), "{line}: {rows:?}");
        assert!(!format!("{rows:?}").contains("hunter2"), "{rows:?}");
    }
    let rows = offered(&with("user = \"me\"", "user = \"me:hunter2\"")).unwrap().rows;
    assert_eq!(rows, [Row { key: "tunnels.hop.user".into(), values: Values::Hidden, looser: false }]);
    assert_eq!(offered(&with("host = \"db\"", "host = \"db;password=hunter2\"")), None);
    assert_eq!(offered(&with("host = \"bastion\"", "host = \"me:hunter2@bastion\"")), None);
}

/// A save after it writes nothing of what was taken, and still tells what others changed besides.
#[test]
fn a_save_after_it_sees_no_change_here() {
    let dir = std::env::temp_dir().join(format!("datarig-take-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.toml");
    let now =
        with("port = 5432", "port = 6432").replace("name = \"stock\"\nhost = \"db\"", "name = \"stock\"\nhost = \"x\"");
    std::fs::write(&path, &now).unwrap();
    let base = part::read(FILE).unwrap().config.base;
    let mut c = base.taken(&offered(&now).unwrap()).unwrap().unwrap();
    assert_eq!((c.connections[0].port, c.connections[1].host.as_str()), (6432, "db"));
    let save = |c: &mut Config, theme: &str| {
        let mut base = std::mem::take(&mut c.base);
        let settings = Settings {
            version: c.version,
            language: &c.language,
            icons: c.icons,
            theme,
            default_source: c.default_source,
            prefs: c.prefs,
        };
        let profiles = Profiles {
            connections: &c.connections,
            tunnels: &c.tunnels,
            sessions: Some(&c.sessions),
            environments: Some(c.policies.environments()),
            default_rules: Some(c.policies.default_rules()),
            folders: &c.folders,
            last_used: c.last_used,
        };
        let saved = base.save(&path, settings, profiles).unwrap();
        c.base = base;
        saved
    };
    let theme = c.theme.clone();
    assert!(save(&mut c, &theme).foreign, "the other's change of stock is told");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), now);
    save(&mut c, "nord");
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.replace("theme = \"nord\"\n", ""), now);
    // All of it taken: nothing is left to be told.
    std::fs::write(&path, with("port = 5432", "port = 7")).unwrap();
    let mut c = part::read(FILE)
        .unwrap()
        .config
        .base
        .taken(&offered(&with("port = 5432", "port = 7")).unwrap())
        .unwrap()
        .unwrap();
    assert!(!save(&mut c, "nord").foreign);
    // It is for the file that was known, and for no other.
    assert!(c.base.taken(&offered(&now).unwrap()).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The password is a line of its own, beside what else changes. It is taken over, and never shown.
#[test]
fn another_password_is_a_line_without_it() {
    let of = |dsn: &str| {
        format!(
            "version = 2\n[[connections]]\nid = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01\"\nname = \"x\"\ndsn = \"{dsn}\"\n"
        )
    };
    let offer = |a: &str, b: &str| {
        let known = view(&of(a));
        offer(&known, &view(&of(b)), &known.here(0))
    };
    let hidden = |values| Row { key: "password".into(), values, looser: false };
    let o = offer("host=a user=u password=zzOLD", "host=a user=u password=zzNEW").unwrap();
    assert_eq!(o.rows, [hidden(Values::Hidden)]);
    assert!(!format!("{o:?}").contains("zz"), "{o:?}");
    assert!(o.then.contains("zzNEW"));
    let o = offer("postgres://u:zzOLD@a,b/d", "postgres://u:zzNEW@a,c/d").unwrap();
    assert_eq!(o.rows, [row("dsn", "postgres://u@a,b/d", "postgres://u@a,c/d", false), hidden(Values::Hidden)]);
    let o = offer("host=a user=u password=zzOLD", "host=b user=u").unwrap();
    assert_eq!(o.rows.last(), Some(&hidden(Values::Gone)));
    let o = offer("host=a user=u", "host=a user=u password=zzNEW").unwrap();
    assert_eq!(o.rows, [hidden(Values::New)]);
    // Which part is the password cannot be told.
    let unclear = |p: &str| format!("postgres://u:1/{p}@a/d?application_name=x");
    assert_eq!(offer(&unclear("zzOLD"), &unclear("zzNEW")), None);
}

/// A password that is alone changes nothing that this window stands on. With an environment, a tunnel or the server it
/// does, also with what only shows.
#[test]
fn a_password_alone_is_told_from_one_with_more() {
    let new = with("policy = \"prod\"\n", "policy = \"prod\"\npassword = \"zzNEW\"\n");
    let o = offered(&new).unwrap();
    assert!(o.password_only() && o.alone(), "{o:?}");
    for (more, only) in [
        (new.replace("# The live ones.\n[policy.prod]\n", "[policy.prod]\nbadge = \"LIVE\"\n"), true),
        (new.replace("port = 5432", "port = 6432"), false),
        (new.replace("read_only = true", "read_only = false"), false),
        (new.replace("host = \"bastion\"", "host = \"elsewhere\""), false),
    ] {
        assert_ne!(more, new);
        let o = offered(&more).unwrap();
        assert_eq!(o.password_only(), only, "{o:?}");
        assert!(!only || !o.alone(), "{o:?}");
    }
    // Not of this connection.
    assert!(offered(&new.replace("[policy.dev]", "[policy.dev]\nread_only = true")).unwrap().alone());
}
