use super::*;
use crate::policy::Confirm;

const ID: &str = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01";

/// `shop` in environment `prod`, through tunnel `hop`, with Startup SQL of its environment and its own.
const FILE: &str = r#"version = 2
theme = "nord"
lock_wait = "30s"
idle_disconnect = "1h"

[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01"
name = "shop"
driver = "postgres"
host = "db.example.com"
port = 5432
user = "app"
database = "shop"
sslmode = "require"
password_source = "command"
password_command = "pass shop"
policy = "prod"
tunnel = "hop"
startup_sql = ["set work_mem = '64MB'"]

[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c02"
name = "other"
policy = "dev"

[policy.default]
tx_idle_warning = "5m"

[policy.prod]
read_only = true
confirm = "writes"
commit = "manual"
read_only_functions = ["app.f"]
read_only_extensions = ["postgis"]
paging = "hold"
paging_idle_timeout = "30s"
tx_idle_rollback = "10m"
startup = { postgres = "mine" }

[policy.free]
paging = "hold"

[policy.dev]
confirm = "destructive"

[tunnels.hop]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c03"
host = "bastion"
user = "me"
auth = "password"
secret_source = "env"
secret_env = "HOP"

[startup.mine]
dbms = "postgres"
sql = ["set statement_timeout = '5s'"]
"#;

fn view(text: &str) -> View {
    View::of(text).unwrap_or_else(|e| panic!("{e:?}\n{text}"))
}

/// What is said of `shop` when `known` was read and nothing was changed here, and the file is `now`.
fn verdict(known: &str, now: &str) -> Verdict {
    let known = view(known);
    judge(&known, &view(now), &known.here(0))
}

fn with(from: &str, to: &str) -> String {
    assert!(FILE.contains(from), "{from}");
    FILE.replacen(from, to, 1)
}

fn line(text: &str, start: &str) -> usize {
    text.lines().position(|l| l.starts_with(start)).unwrap() + 1
}

#[test]
fn nothing_changed_opens() {
    assert_eq!(verdict(FILE, FILE), Verdict::Same);
}

#[test]
fn what_has_no_order_keeps_it_closed_when_it_is_different() {
    for (from, to, key) in [
        ("driver = \"postgres\"", "driver = \"mysql\"", "connections.driver"),
        ("db.example.com", "db2.example.com", "connections.host"),
        ("port = 5432", "port = 6432", "connections.port"),
        ("user = \"app\"", "user = \"admin\"", "connections.user"),
        ("database = \"shop\"", "database = \"live\"", "connections.database"),
        ("sslmode = \"require\"", "sslmode = \"verify-full\"", "connections.sslmode"),
        ("sslmode = \"require\"", "sslmode = \"disable\"", "connections.sslmode"),
        ("policy = \"prod\"", "sslrootcert = \"/ca\"\npolicy = \"prod\"", "connections.sslrootcert"),
        ("policy = \"prod\"", "statement_cache = false\npolicy = \"prod\"", "connections.statement_cache"),
        ("pass shop", "pass live", "connections.password_command"),
        ("work_mem", "maintenance_work_mem", "connections.startup_sql"),
        ("host = \"bastion\"", "host = \"other\"", "tunnels.hop.host"),
        ("user = \"me\"", "user = \"me\"\nport = 23", "tunnels.hop.port"),
        ("auth = \"password\"", "auth = \"keyboard-interactive\"", "tunnels.hop.auth"),
        ("\"HOP\"", "\"HOP2\"", "tunnels.hop.secret_env"),
        ("statement_timeout = '5s'", "statement_timeout = '9s'", "startup.mine.sql"),
    ] {
        let now = with(from, to);
        match verdict(FILE, &now) {
            Verdict::Changed(c) => {
                assert_eq!(c.key, key);
                let there = c.line.and_then(|n| now.lines().nth(n - 1)).unwrap_or_default();
                assert!(there.starts_with(key.rsplit('.').next().unwrap()), "{key}: {there}");
            }
            v => panic!("{from} -> {to}: {v:?}"),
        }
    }
}

#[test]
fn a_tunnel_that_is_gone_from_the_connection_keeps_it_closed() {
    let now = with("tunnel = \"hop\"\n", "");
    assert_eq!(verdict(FILE, &now), Verdict::Changed(Change { key: "connections.tunnel".into(), line: None }));
}

/// Each rule of `[policy.prod]`: a stricter value, a looser one.
const RULES: [(&str, &str, &str, &str); 11] = [
    ("read_only", "read_only = false", "read_only = true", ""),
    ("confirm", "confirm = \"destructive\"", "confirm = \"writes\"", ""),
    ("commit", "commit = \"auto\"", "commit = \"manual\"", ""),
    ("read_only_functions", "read_only_functions = [\"a\", \"b\"]", "read_only_functions = [\"a\"]", RO),
    ("read_only_extensions", "read_only_extensions = [\"a\", \"b\"]", "read_only_extensions = [\"b\"]", RO),
    ("paging", "paging = \"hold\"", "paging = \"no_hold\"", ""),
    ("paging_idle_timeout", "paging_idle_timeout = \"off\"", "paging_idle_timeout = \"10s\"", "paging = \"hold\""),
    ("tx_idle_warning", "tx_idle_warning = \"9m\"", "tx_idle_warning = \"1m\"", ""),
    ("tx_idle_rollback", "tx_idle_rollback = \"off\"", "tx_idle_rollback = \"30m\"", ""),
    ("idle_disconnect", "idle_disconnect = \"off\"", "idle_disconnect = \"5m\"", ""),
    ("lock_wait", "lock_wait = \"20s\"", "lock_wait = \"2s\"", ""),
];
const RO: &str = "read_only = true";

fn ruled(table: &str, rule: &str, rest: &str) -> String {
    let policy = if table == "prod" { "policy = \"prod\"\n" } else { "" };
    let prod = if table == "prod" { "" } else { "[policy.prod]\n" };
    format!(
        "version = 2\n[[connections]]\nid = \"{ID}\"\nname = \"shop\"\n{policy}{prod}[policy.{table}]\n{rule}\n{rest}\n"
    )
}

#[test]
fn a_stricter_rule_closes_and_a_looser_one_opens() {
    for table in ["prod", "default"] {
        for (key, loose, strict, rest) in RULES {
            let (loose, strict) = (ruled(table, loose, rest), ruled(table, strict, rest));
            let change = |text: &str| Change { key: format!("policy.{table}.{key}"), line: Some(line(text, key)) };
            assert_eq!(verdict(&loose, &strict), Verdict::Changed(change(&strict)), "{key}");
            assert_eq!(verdict(&strict, &loose), Verdict::Looser(change(&loose)), "{key}");
        }
    }
}

#[test]
fn an_environment_that_leaves_a_rule_out_follows_the_top_and_not_the_default_rules() {
    let now = with("lock_wait = \"30s\"", "lock_wait = \"3s\"");
    assert_eq!(verdict(FILE, &now), Verdict::Changed(Change { key: "lock_wait".into(), line: Some(3) }));
    let now = with("tx_idle_warning = \"5m\"", "tx_idle_warning = \"1m\"");
    assert_eq!(verdict(FILE, &now), Verdict::Same, "built in for `prod`");
}

/// The key that is gone is named, and not another one that nobody touched.
#[test]
fn a_key_that_was_taken_out_is_named() {
    let gone = |key: &str| Change { key: key.into(), line: None };
    for (line, key) in [
        ("paging = \"hold\"", "policy.prod.paging"),
        ("tx_idle_warning = \"off\"", "policy.prod.tx_idle_warning"),
        ("tx_idle_rollback = \"off\"", "policy.prod.tx_idle_rollback"),
        ("read_only = true\nread_only_functions = [\"f\"]", "policy.prod.read_only"),
    ] {
        let (with, without) = (ruled("prod", line, ""), ruled("prod", "", ""));
        match verdict(&with, &without) {
            Verdict::Changed(c) | Verdict::Looser(c) => assert_eq!(c, gone(key)),
            v => panic!("{key}: {v:?}"),
        }
    }
    let now = with("startup = { postgres = \"mine\" }\n", "");
    assert_eq!(verdict(FILE, &now), Verdict::Changed(gone("policy.prod.startup")));
    assert_eq!(verdict(FILE, &with("port = 5432", "")), Verdict::Same, "its default");
}

/// The line that names another tunnel or environment, and not one of theirs that nobody touched.
#[test]
fn another_tunnel_or_environment_is_named_where_it_is_chosen() {
    let known = format!(
        "{FILE}[tunnels.other]\nid = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c04\"\nhost = \"o\"\nuser = \"me\"\nauth = \"agent\"\n\
         [policy.twin]\nread_only = true\nconfirm = \"writes\"\ncommit = \"manual\"\nread_only_functions = [\"app.f\"]\n\
         read_only_extensions = [\"postgis\"]\npaging = \"hold\"\npaging_idle_timeout = \"30s\"\ntx_idle_rollback = \"10m\"\n\
         startup = {{ postgres = \"second\" }}\n[startup.second]\ndbms = \"postgres\"\nsql = [\"set x = 1\"]\n"
    );
    for (from, to, key) in [
        ("tunnel = \"hop\"", "tunnel = \"other\"", "connections.tunnel"),
        ("policy = \"prod\"", "policy = \"twin\"", "connections.policy"),
    ] {
        let now = known.replacen(from, to, 1);
        let place = Change { key: key.into(), line: Some(line(&now, to)) };
        assert_eq!(verdict(&known, &now), Verdict::Changed(place));
    }
}

#[test]
fn a_key_file_is_named_and_not_the_mode_that_follows_from_it() {
    let of =
        |rest: &str| format!("version = 2\n[[connections]]\nid = \"{ID}\"\nname = \"x\"\ndriver = \"mysql\"\n{rest}");
    let (without, with) = (of(""), of("server_public_key_file = \"/k.pem\"\n"));
    let said = |line| Verdict::Changed(Change { key: "connections.server_public_key_file".into(), line });
    assert_eq!(verdict(&without, &with), said(Some(6)));
    assert_eq!(verdict(&with, &without), said(None));
}

#[test]
fn another_environment_counts_by_its_rules() {
    let from_dev = with("policy = \"prod\"", "policy = \"dev\"")
        .replace("startup = { postgres = \"mine\" }\n", "")
        .replacen("paging = \"hold\"\n", "", 1);
    let to_prod = from_dev.replacen("policy = \"dev\"", "policy = \"prod\"", 1);
    assert!(matches!(verdict(&from_dev, &to_prod), Verdict::Changed(c) if c.key == "connections.policy"));
    assert!(matches!(verdict(&to_prod, &from_dev), Verdict::Looser(_)));
    // Named so in the file, but it is not there.
    let missing = with("policy = \"prod\"", "policy = \"gone\"");
    assert!(matches!(verdict(FILE, &missing), Verdict::Changed(c) if c.key == "connections.policy"));
}

#[test]
fn names_display_settings_and_what_others_use_change_nothing() {
    let renamed = FILE
        .replace("policy.prod]", "policy.live]")
        .replace("policy = \"prod\"", "policy = \"live\"")
        .replace("tunnels.hop]", "tunnels.jump]")
        .replace("tunnel = \"hop\"", "tunnel = \"jump\"")
        .replace("startup.mine]", "startup.ours]")
        .replace("\"mine\"", "\"ours\"")
        .replace("name = \"shop\"", "name = \"store\"");
    assert_eq!(verdict(FILE, &renamed), Verdict::Same);
    for (from, to) in [
        ("theme = \"nord\"", "theme = \"other\"\npage_size = 9\nlast_used = \"8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c02\""),
        ("name = \"shop\"", "name = \"shop\"\ncolor = \"red\"\nicon = \"x\"\nfolder = \"a/b\"\npassword = \"p\""),
        ("read_only = true", "read_only = true\ncolor = \"red\"\nbadge = \"LIVE\"\nspill_limit = \"1MB\""),
        ("confirm = \"destructive\"", "read_only = true"),
        ("user = \"me\"", "user = \"me\"\nkeepalive = 5\ntimeout = 3"),
        ("port = 5432\n", ""),
        ("[policy.prod]", "# a comment\n[policy.prod]"),
        ("[startup.mine]", "[startup.more]\ndbms = \"postgres\"\nsql = []\n[startup.mine]"),
        ("theme = \"nord\"", "[secrets]\ndefault_source = \"prompt\"\n[updates]\ncheck = \"off\""),
    ] {
        // A table can only stand after the top-level keys.
        let now = if to.starts_with("[secrets]") { format!("{FILE}{to}\n") } else { with(from, to) };
        assert_eq!(verdict(FILE, &now), Verdict::Same, "{to}");
    }
}

#[test]
fn a_password_may_move_to_another_store() {
    let known = with("password_source = \"command\"\npassword_command = \"pass shop\"\n", "");
    let now = known.replacen("policy = \"prod\"", "password_source = \"file\"\npolicy = \"prod\"", 1);
    assert_eq!(verdict(&known, &now), Verdict::Same);
}

#[test]
fn a_dsn_counts_without_its_password() {
    // One that stays a DSN: two hosts.
    let of = |dsn: &str| format!("version = 2\n[[connections]]\nid = \"{ID}\"\nname = \"shop\"\ndsn = \"{dsn}\"\n");
    let known = of("postgres://app:one@a,b/shop?application_name=x");
    assert!(view(&known).here(0).connection.dsn.is_some());
    assert_eq!(verdict(&known, &of("postgres://app:two@a,b/shop?application_name=x")), Verdict::Same);
    // The other ways to write one.
    for form in [
        "host=a user=app password={}",
        "user=app password = '{}' host=a",
        "postgres://app@a,b/shop?password={}&connect_timeout=3",
    ] {
        let (one, two) = (of(&form.replace("{}", "one")), of(&form.replace("{}", "two")));
        assert!(view(&one).here(0).connection.dsn.is_some(), "{form}");
        assert_eq!(verdict(&one, &two), Verdict::Same, "{form}");
        assert!(matches!(verdict(&one, &one.replace("app", "admin")), Verdict::Changed(_)), "{form}");
    }
    // It was moved to a store, and taken out.
    for (with, without) in [
        ("postgres://app:one@a,b/shop", "postgres://app@a,b/shop"),
        ("postgres://app@a,b/shop?password=one", "postgres://app@a,b/shop"),
        ("host=a user=app password=one", "host=a user=app"),
    ] {
        assert_eq!(verdict(&of(with), &of(without)), Verdict::Same, "{with}");
    }
    let place = Change { key: "connections.dsn".into(), line: Some(5) };
    assert_eq!(verdict(&known, &of("postgres://app:one@a,c/shop?application_name=x")), Verdict::Changed(place));
}

/// The password in the file is another one: that is told, and never one of them.
#[test]
fn another_password_is_told_and_not_shown() {
    use PasswordNow::{Another, Gone, Moved, New};
    let of = |lines: &str| format!("version = 2\n[[connections]]\nid = \"{ID}\"\nname = \"shop\"\n{lines}\n");
    let dsn = |d: &str| of(&format!("dsn = \"{d}\""));
    let told = |known: &str, now: &str| {
        let (known, now) = (view(known), view(now));
        let p = password(&known, &now, &known.here(0));
        let said = format!("{p:?}");
        assert!(!said.contains("zzOLD") && !said.contains("zzNEW"), "{said}");
        p.map(|p| (p.is, p.clear))
    };
    // It stays a connection string, and has it in it.
    for form in [
        "postgres://app:{}@a,b/shop",
        "postgres://app%40corp:{}@a/shop?application_name=x",
        "postgres://app@a,b/shop?password={}&connect_timeout=3",
        "postgres://app@a/shop?p%61ssword={}&connect_timeout=3",
        "host=a user=app password={}",
        "user=app password = '{}' host=a",
    ] {
        let (old, new) = (dsn(&form.replace("{}", "zzOLD")), dsn(&form.replace("{}", "zzNEW")));
        assert!(view(&old).here(0).connection.dsn.is_some(), "{form}");
        assert_eq!(told(&old, &new), Some((Another, true)), "{form}");
        assert_eq!(verdict(&old, &new), Verdict::Same, "{form}");
        assert_eq!(told(&old, &old.replace("name = \"shop\"", "name = \"store\"")), None, "{form}");
        assert_eq!(told(&old, &dsn(&form.replace("{}", ""))), Some((Gone, true)), "{form}");
        assert_eq!(told(&dsn(&form.replace("{}", "")), &new), Some((New, true)), "{form}");
    }
    // The same one, written in another way.
    let same = ("postgres://app:zz%4fLD@a,b/shop", "postgres://app:zzOLD@a,b/shop");
    assert_eq!(told(&dsn(same.0), &dsn(same.1)), None);
    // What is the password cannot be told for certain, only that something is another one.
    let unclear = |p: &str| dsn(&format!("postgres://app:1/{p}@a/shop?application_name=x"));
    assert_eq!(told(&unclear("zzOLD"), &unclear("zzNEW")), Some((Another, false)));

    // Beside the address, as a URL becomes fields: datarig moves it to a store, so what is there is new.
    for (driver, url) in [("postgres", "postgres"), ("mysql", "mysql"), ("mariadb", "mariadb"), ("sqlserver", "mssql")]
    {
        let fields = |more: &str| {
            of(&format!("driver = \"{driver}\"\nhost = \"a\"\nuser = \"app\"\ndatabase = \"shop\"\n{more}"))
        };
        let (moved, old) = (fields(""), fields("password = \"zzOLD\""));
        let new = of(&format!("driver = \"{driver}\"\ndsn = \"{url}://app:zzNEW@a/shop\""));
        assert_eq!(told(&moved, &new), Some((New, true)), "{driver}");
        assert_eq!(told(&old, &new), Some((Another, true)), "{driver}");
        assert_eq!(told(&old, &moved), Some((Moved, true)), "{driver}");
        assert_eq!(told(&moved, &moved.replace("shop\"\n", "shop\"\n\n")), None, "{driver}");
        // It is not used with these.
        for source in ["command\"\npassword_command = \"x", "env\"\npassword_env = \"X", "prompt"] {
            let of = |p: &str| fields(&format!("password_source = \"{source}\"\n{p}"));
            assert_eq!(told(&of(""), &of("password = \"zzNEW\"")), None, "{driver} {source}");
        }
    }
    // The same change of the file, whether this process has a password by now or not: it was read from a store.
    let of_dsn = |d: &str| view(&dsn(d));
    let (known, now) = (of_dsn("host=a"), of_dsn("host=a password=zzNEW"));
    let mut read = known.here(0).connection.clone();
    read.password = "zzOLD".into();
    let read = known.with(&read);
    let (first, then) = (password(&known, &now, &known.here(0)).unwrap(), password(&known, &now, &read).unwrap());
    assert_eq!((first.is, then.is), (New, Another));
    assert!(first == then, "it is the same change");
    let other = password(&known, &of_dsn("host=a password=zzOTHER"), &read).unwrap();
    assert!(then != other, "it is another change");

    // The one that this process has is the one in the file: a change that could not be saved.
    let (known, now) = (view(&dsn("host=a password=zzOLD")), view(&dsn("host=a password=zzNEW")));
    assert_eq!(password(&known, &now, &now.here(0)), None);
}

#[test]
fn the_order_of_what_is_allowed_does_not_count() {
    let of = |all: &str| ruled("prod", &format!("read_only_functions = {all}"), RO);
    assert_eq!(verdict(&of("[\"a\", \"b\"]"), &of("[\"b\", \"a\", \"a\"]")), Verdict::Same);
}

#[test]
fn a_deleted_connection_is_gone_and_one_never_saved_is_not() {
    let start = FILE.find("[[connections]]").unwrap();
    let second = FILE.rfind("[[connections]]").unwrap();
    let without = format!("{}{}", &FILE[..start], &FILE[second..]);
    assert_eq!(verdict(FILE, &without), Verdict::Gone);
    let here = view(FILE);
    let other = view(&without);
    assert_eq!(judge(&other, &other, &here.here(0)), Verdict::Same);
}

#[test]
fn what_is_not_known_and_new_keeps_it_closed() {
    let now = with("read_only = true", "read_only = true\nmask = true");
    let place = Change { key: "policy.prod.mask".into(), line: Some(line(&now, "mask")) };
    assert_eq!(verdict(FILE, &now), Verdict::Unknown(place));
    // In what it does not use, or in a display setting.
    assert_eq!(verdict(FILE, &with("[policy.dev]", "[policy.dev]\nmask = true")), Verdict::Same);
    assert_eq!(verdict(FILE, &with("theme = \"nord\"", "icons = \"some\"")), Verdict::Same);
}

/// A change made here that could not be saved is not one of others.
#[test]
fn what_was_changed_only_here_is_not_the_files() {
    let known = view(FILE);
    let changed = view(&with("db.example.com", "here.example.com").replace("read_only = true", "read_only = false"));
    assert_eq!(judge(&known, &known, &changed.here(0)), Verdict::Same);
    // Others made the same change.
    assert_eq!(judge(&known, &changed, &changed.here(0)), Verdict::Same);
    // Others changed something else: that counts, and only that.
    let port = view(&with("port = 5432", "port = 1"));
    assert!(matches!(judge(&known, &port, &changed.here(0)), Verdict::Changed(c) if c.key == "connections.port"));
}

/// Not blamed on others: the port could not be saved here, and they only allowed more.
#[test]
fn an_unsaved_change_here_does_not_refuse_a_looser_rule_there() {
    let (known, mine) = (view(FILE), view(&with("port = 5432", "port = 6432")));
    let now = view(&with("read_only = true", "read_only = false"));
    assert!(matches!(judge(&known, &now, &mine.here(0)), Verdict::Looser(c) if c.key == "policy.prod.read_only"));
}

/// A file that cannot be written never gets the ids: each reading makes others up.
#[test]
fn a_connection_without_an_id_is_found_by_its_name() {
    let id = format!("id = \"{ID}\"\n");
    let known = FILE.replacen(&id, "", 1);
    let live = known.replacen("db.example.com", "db2.example.com", 1);
    let display = known.replacen("nord", "other", 1);
    assert_ne!(view(&known).here(0).connection.id, view(&known).here(0).connection.id);
    assert_eq!(verdict(&known, &known), Verdict::Same);
    assert_eq!(verdict(&known, &display), Verdict::Same);
    assert!(matches!(verdict(&known, &live), Verdict::Changed(c) if c.key == "connections.host"));
    assert_eq!(
        verdict(
            &known,
            &known.replacen("\"shop\"\ndriver", "\"gone\"\nuser = \"x\"\ndriver", 1).replacen(
                "user = \"app\"\n",
                "",
                1
            )
        ),
        Verdict::Gone
    );
    // Another datarig wrote the ids into it.
    assert_eq!(verdict(&known, FILE), Verdict::Same);
    let changed = with("port = 5432", "port = 1");
    assert!(matches!(verdict(&known, &changed), Verdict::Changed(c) if c.key == "connections.port"));
    // Somebody took them out.
    assert_eq!(verdict(FILE, &display), Verdict::Same);
    assert!(matches!(verdict(FILE, &live), Verdict::Changed(_)));
}

/// Others without an id do not make a deleted one look as if it were there.
#[test]
fn a_new_connection_with_an_id_is_not_the_deleted_one_of_its_name() {
    let known = format!("{FILE}\n[[connections]]\nname = \"no id\"\n");
    let now = known.replacen(ID, "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c09", 1);
    assert_eq!(verdict(&known, &now), Verdict::Gone);
}

#[test]
fn of_several_with_one_name_and_no_id_none_may_have_changed() {
    let of = |a: &str, b: &str| {
        format!(
            "version = 2\n[[connections]]\nname = \"x\"\nhost = \"{a}\"\n[[connections]]\nname = \"x\"\nhost = \"{b}\"\n"
        )
    };
    let known = view(&of("a", "b"));
    for i in [0, 1] {
        let said = |now: &str| judge(&known, &view(now), &known.here(i));
        assert_eq!(said(&format!("theme = \"nord\"\n{}", of("a", "b"))), Verdict::Same);
        assert!(matches!(said(&of("a", "c")), Verdict::Changed(_)));
        assert!(matches!(said(&of("c", "b")), Verdict::Changed(_)));
        assert_eq!(said("version = 2\n[[connections]]\nname = \"x\"\nhost = \"a\"\n"), Verdict::Gone);
    }
}

/// One made here that was not saved has nothing to do with another one of its name.
#[test]
fn one_that_was_never_saved_is_not_taken_for_another_of_its_name() {
    let known = view("version = 2\n");
    let now = view("version = 2\n[[connections]]\nname = \"shop\"\nhost = \"elsewhere\"\n");
    assert_eq!(judge(&known, &now, &view(FILE).here(0)), Verdict::Same);
}

/// A looser change before a stricter one does not let it through.
#[test]
fn one_stricter_rule_is_enough() {
    let now = with("confirm = \"writes\"", "confirm = \"destructive\"").replace("\"10m\"", "\"1m\"");
    assert!(matches!(verdict(FILE, &now), Verdict::Changed(c) if c.key == "policy.prod.tx_idle_rollback"));
}

/// The value can be a password.
#[test]
fn no_value_is_told() {
    let now = with("pass shop", "echo hunter2");
    assert!(!format!("{:?}", verdict(FILE, &now)).contains("hunter2"));
}

/// Files put together at random: what opens is held here to rules at least as strict as the file's, and
/// goes to the same place.
#[test]
fn what_opens_is_never_looser_than_the_file() {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut pick = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut made = || {
        let mut t = String::from("version = 2\n");
        t += ["", "lock_wait = \"5s\"\n", "lock_wait = \"1m\"\n"][pick(3)];
        t += &format!("[[connections]]\nid = \"{ID}\"\nname = \"shop\"\n");
        t += ["", "host = \"a\"\n"][(pick(8) == 0) as usize];
        t += ["", "policy = \"one\"\n", "policy = \"two\"\n", "policy = \"none\"\n"][[0, 1, 1, 2, 2, 2, 3][pick(7)]];
        for table in ["default", "one", "two"] {
            t += &format!("[policy.{table}]\n");
            for (_, loose, strict, _) in RULES {
                match pick(6) {
                    0 => t += &format!("{loose}\n"),
                    1 => t += &format!("{strict}\n"),
                    _ => {}
                }
            }
        }
        t
    };
    let (mut opened, mut closed) = (0, 0);
    for _ in 0..3000 {
        let (known, now) = (made(), made());
        let v = verdict(&known, &now);
        if !matches!(v, Verdict::Same | Verdict::Looser(_)) {
            closed += 1;
            continue;
        }
        opened += 1;
        let (known, now) = (view(&known), view(&now));
        let (here, there) = (known.here(0), now.here(0));
        assert_eq!(here.connection.host, there.connection.host);
        let of = |h: &Here| h.policies.get(h.connection.policy.as_deref()).ok();
        let (Some(mine), Some(theirs)) = (of(&here), of(&there)) else {
            assert!(of(&there).is_none() == of(&here).is_none());
            continue;
        };
        let most = |d: Option<Duration>| d.unwrap_or(Duration::MAX);
        assert!(mine.read_only || !theirs.read_only);
        assert!(mine.confirm == Confirm::Writes || theirs.confirm != Confirm::Writes);
        assert!(mine.commit == CommitRule::Manual || theirs.commit != CommitRule::Manual);
        assert!(most(mine.tx_idle_rollback) <= most(theirs.tx_idle_rollback));
        assert!(most(mine.lock_wait.unwrap_or(here.lock_wait)) <= most(theirs.lock_wait.unwrap_or(there.lock_wait)));
        if theirs.read_only {
            assert!(mine.read_only_functions.iter().all(|f| theirs.read_only_functions.contains(f)));
        }
    }
    assert!(opened > 100 && closed > 100, "{opened} opened, {closed} closed");
}
