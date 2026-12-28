use super::*;

const ONE: &str = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01";
const TWO: &str = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c02";
const TUNNEL: &str = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c03";

/// Four connections, one for each way to be closed, and one that has none of them.
fn file() -> String {
    format!(
        r#"version = 2
page_size = 100
[[connections]]
id = "{ONE}"
name = "plain"
[[connections]]
id = "{TWO}"
name = "prod"
policy = "prod"
[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c04"
name = "far"
tunnel = "hop"
[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c05"
name = "starts"
startup = "mine"
[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c06"
name = "inherits"
policy = "maps"
[policy.default]
confirm = "writes"
[policy.prod]
read_only = true
color = "red"
[policy.maps]
startup = {{ postgres = "mine" }}
[tunnels.hop]
id = "{TUNNEL}"
host = "h"
user = "u"
auth = "agent"
[startup.mine]
dbms = "postgres"
sql = ["SET work_mem = '64MB'"]
[grid]
cell_colors = "off"
[secrets]
default_source = "keychain"
[updates]
check = "off"
[history]
filters = "off"
"#
    )
}

/// `file` with `line` put in after the line `after`.
fn with(after: &str, line: &str) -> String {
    let text = file();
    assert_eq!(text.matches(after).count(), 1, "{after}");
    text.replace(after, &format!("{after}\n{line}"))
}

fn closed(p: &InPart) -> Vec<&str> {
    p.config.connections.iter().filter(|c| p.closed(c).is_some()).map(|c| c.name.as_str()).collect()
}

const ALL: [&str; 5] = ["plain", "prod", "far", "starts", "inherits"];

#[test]
fn a_file_that_is_known_is_read_as_ever() {
    let p = read(&file()).unwrap();
    assert!(p.unread.is_empty() && closed(&p).is_empty());
    assert_eq!(p.config.connections.len(), 5);
}

/// For each place: a key that is not known, and a value that is not. What it closes, and that the
/// rest is read.
#[test]
fn the_place_of_what_is_unknown_decides() {
    let conn = "name = \"plain\"";
    let env = "[policy.prod]";
    let default = "[policy.default]";
    let tunnel = "host = \"h\"";
    let preset = "dbms = \"postgres\"";
    let top = "page_size = 100";
    let cases: &[(&str, &str, &str, &[&str])] = &[
        (conn, "mask = true", "connections.mask", &["plain"]),
        (conn, "sslmode = 7", "connections.sslmode", &["plain"]),
        (conn, "password_source = \"vault\"", "connections.password_source", &["plain"]),
        (conn, "ssh = { host = \"h\", verify = \"ca\" }", "connections.ssh.verify", &["plain"]),
        (conn, "ssh = { auth = \"hardware\" }", "connections.ssh.auth", &["plain"]),
        (env, "mask_columns = [\"a\"]", "policy.prod.mask_columns", &["prod"]),
        (env, "commit = \"two_people\"", "policy.prod.commit", &["prod"]),
        (env, "comit = \"manual\"", "policy.prod.comit", &["prod"]),
        (default, "mask = true", "policy.default.mask", &ALL),
        (default, "commit = \"later\"", "policy.default.commit", &ALL),
        (top, "lock_wait = \"soon\"", "lock_wait", &ALL),
        (top, "idle_disconnect = \"never\"", "idle_disconnect", &ALL),
        (tunnel, "verify = \"ca\"", "tunnels.hop.verify", &["far"]),
        (tunnel, "port = \"any\"", "tunnels.hop.port", &["far"]),
        (preset, "when = \"always\"", "startup.mine.when", &["starts", "inherits"]),
        // Nothing that is closed: the default, and it is told.
        (conn, "color = \"plaid\"", "connections.color", &[]),
        (env, "badge = \"much too long for one\"", "policy.prod.badge", &[]),
        (top, "copy_format = \"yaml\"", "copy_format", &[]),
        ("[grid]", "stripes = true", "grid.stripes", &[]),
        ("[grid]", "size_heat = \"rainbow\"", "grid.size_heat", &[]),
        ("[secrets]", "vault = \"x\"", "secrets.vault", &[]),
        ("[updates]", "channel = \"beta\"", "updates.channel", &[]),
        ("[history]", "days = 3", "history.days", &[]),
    ];
    for (after, line, key, closes) in cases {
        let text = with(after, line);
        assert!(parse(&text).is_err(), "{line}: known by now");
        let p = read(&text).unwrap_or_else(|e| panic!("{line}: {e:?}"));
        let [u] = p.unread.as_slice() else { panic!("{line}: {:?}", p.unread) };
        let at = text.lines().position(|l| l == *line).unwrap() + 1;
        assert_eq!((u.key.as_str(), u.line), (*key, Some(at)));
        assert_eq!(closed(&p), *closes, "{line}");
        let names: Vec<&str> = p.config.connections.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ALL, "{line}");
        // The rest of the table it stands in is read.
        assert!(p.config.policies.get(Some("prod")).unwrap().read_only, "{line}");
        assert_eq!(p.config.policies.get(None).unwrap().confirm, policy::Confirm::Writes, "{line}");
    }
}

/// Tables whose default could do what the user has forbidden.
#[test]
fn a_table_that_asks_for_care_says_so() {
    for (after, careful) in
        [("[secrets]", Careful::Secrets), ("[updates]", Careful::Updates), ("[history]", Careful::History)]
    {
        let p = read(&with(after, "new = 1")).unwrap();
        assert_eq!(p.unread[0].effect, Effect::Careful(careful));
    }
}

/// A name at the top level that is not known may be a misspelt `[policy.default]`.
#[test]
fn an_unknown_table_at_the_top_closes_everything() {
    for (line, key) in [
        ("polcy = { default = { read_only = true } }", "polcy"),
        ("grid2 = { stripes = true }", "grid2"),
        ("connection = [{ name = \"x\" }]", "connection"),
    ] {
        let p = read(&with("page_size = 100", line)).unwrap();
        assert_eq!((p.unread[0].key.as_str(), closed(&p)), (key, ALL.to_vec()), "{line}");
    }
    // Of the right name and not a table: the rules in it are not known.
    let p = read(&format!("version = 2\npolicy = 3\n[[connections]]\nid = \"{ONE}\"\nname = \"a\"\n")).unwrap();
    assert_eq!((p.unread[0].key.as_str(), closed(&p)), ("policy", vec!["a"]));
}

/// Several at once, in the forms a file can have.
#[test]
fn everything_unknown_is_told_with_its_line() {
    let text = format!(
        "version = 2\npolicy.prod.mask = 1\npolicy.prod.read_only = true\npolicy.prod.veil = 2\n\
         connections = [{{ id = \"{ONE}\", name = \"a\", policy = \"prod\" }}, {{ id = \"{TWO}\", name = \"b\", odd = 1 }}]\n\
         [ui]\ntips = \"on\"\n[ui.grid2]\nx = 1\n"
    );
    let p = read(&text).unwrap();
    let mut seen: Vec<(&str, Option<usize>)> = p.unread.iter().map(|u| (u.key.as_str(), u.line)).collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            ("connections.odd", Some(5)),
            ("policy.prod.mask", Some(2)),
            ("policy.prod.veil", Some(4)),
            ("ui.grid2", Some(8))
        ]
    );
    assert_eq!(closed(&p), ["a", "b"]);
    assert!(p.config.policies.get(Some("prod")).unwrap().read_only);
}

/// Values that are wrong in the same words, and a place where nothing can be read.
#[test]
fn each_of_several_mistakes_of_a_piece_is_told() {
    let p = read(&with("name = \"plain\"", "sslmode = 7\nuser = 7\nmask = 7")).unwrap();
    let mut keys: Vec<&str> = p.unread.iter().map(|u| u.key.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["connections.mask", "connections.sslmode", "connections.user"]);
    assert_eq!(closed(&p), ["plain"]);
    // The same word where two keys take one of a list.
    let line = "password_source = \"vault\"\nssh = { secret_source = \"vault\" }";
    let p = read(&with("name = \"plain\"", line)).unwrap();
    let mut keys: Vec<&str> = p.unread.iter().map(|u| u.key.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["connections.password_source", "connections.ssh.secret_source"]);
    // A value that is wrong, in a table where other keys are needed: they are not what is told, and the
    // rest of the preset is kept.
    let p = read(&with("host = \"h\"", "port = 0")).unwrap();
    assert_eq!((p.unread.len(), p.unread[0].key.as_str(), closed(&p)), (1, "tunnels.hop.port", vec!["far"]));
    assert_eq!(p.config.tunnels[0].settings.host, "h");
    // An environment that is no table: its connections are closed, also as they name one that is not
    // there.
    let text =
        format!("version = 2\n[policy]\nprod = 3\n[[connections]]\nid = \"{ONE}\"\nname = \"a\"\npolicy = \"prod\"\n");
    let p = read(&text).unwrap();
    assert_eq!((p.unread[0].key.as_str(), closed(&p)), ("policy.prod", vec!["a"]));
    assert!(p.config.policies.get(Some("prod")).is_err());
}

/// What cannot be read in part, with the error of the whole.
#[test]
fn a_file_is_still_refused_as_a_whole() {
    let unknown = |text: &str| with("page_size = 100", "odd = 1").replace("version = 2", text);
    for (text, why) in [
        (unknown("version = 3"), "a newer format"),
        (unknown("version = 1"), "one that would be migrated"),
        (unknown(""), "without a version, which is the first one"),
        (with("page_size = 100", "odd = "), "not TOML"),
        (file().replace(TWO, "not an id"), "an id that cannot be kept"),
        (format!("{}\n[[connections]]\nname = \"new\"\nodd = 1\n", file()), "no id"),
        (with("page_size = 100", "odd = 1").replace(TWO, ONE), "an id that two have"),
        (with("page_size = 100", "odd = 1").replace("host = \"h\"\n", ""), "a tunnel without a host"),
        (file().replace("host = \"h\"", "verify = \"ca\""), "a tunnel without a host, and something unknown"),
        (with("name = \"plain\"", "color = \"plaid\"\npassword_source = \"env\""), "a source without its variable"),
        (with("page_size = 100", "odd = 1\n[sessions.old]\ndbms = \"postgres\""), "a table and its old name"),
    ] {
        let whole = parse(&text).unwrap_err();
        let part = read(&text).map(|p| p.unread);
        assert_eq!(part, Err(whole), "{why}");
    }
}

/// Every name the parser takes at the top level has its place, and the settings of display get no new
/// one there: an older version closes every connection for a name it does not know. A new table goes
/// below one of these ([`super`], the rule in its head).
#[test]
fn every_top_level_name_has_its_place_and_display_gets_no_new_one() {
    let Err(ConfigError::Syntax(e)) = parse("version = 2\nnot_a_name = 1\n") else { panic!() };
    let known: Vec<&str> = e.detail.split_once("expected one of").unwrap().1.split('`').skip(1).step_by(2).collect();
    assert!(known.contains(&"version") && known.contains(&"policy") && known.len() > 25, "{known:?}");
    for name in &known {
        assert!(*name == KEYMAP || mark(name).is_some(), "{name}: say in `mark` what something unknown in it does");
    }
    assert!(DISPLAY.iter().all(|d| known.contains(d)));
    assert_eq!(DISPLAY.len(), 21, "a new display setting goes below a table that is there, such as [ui]");
}

/// The value of what is not known can be a password: it is not kept. That of a display setting is.
#[test]
fn only_the_value_of_a_known_display_setting_is_kept() {
    let said = |text: &str| -> Vec<Option<String>> {
        let part = read(&format!("version = 2\n{text}")).unwrap();
        assert!(!part.unread.is_empty(), "{text}");
        part.unread.into_iter().map(|u| u.said).collect()
    };
    assert_eq!(said("icons = \"some\"\n"), [Some("some".to_string())]);
    assert_eq!(said("page_size = 0\n"), [Some("0".to_string())]);
    let long = said(&format!("icons = \"{}\"\n", "x".repeat(200)));
    assert_eq!(long[0].as_ref().unwrap().chars().count(), SAID);
    for hidden in [
        "[ui]\nlater = \"pw\"\n",
        "[ui.later]\nkey = \"pw\"\n",
        "icons = [\"pw\"]\n",
        "icons = { token = \"pw\" }\n",
        "[secrets]\ndefault_source = \"pw\"\n",
        "[secrets]\nvault = \"pw\"\n",
        "[updates]\ncheck = \"pw\"\n",
        "[policy.prod]\nconfirm = \"pw\"\n",
        "[policy.default]\nconfirm = \"pw\"\n",
        "later = \"pw\"\n",
    ] {
        assert!(said(hidden).iter().all(Option::is_none), "{hidden}");
    }
}
