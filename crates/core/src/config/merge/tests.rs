use super::super::{Choice, Config, load};
use super::*;
use crate::profile::ProfileId;
use crate::profile::folder::FolderPath;
use std::path::PathBuf;

const ONE: &str = "11111111-1111-4111-8111-111111111111";
const TWO: &str = "22222222-2222-4222-8222-222222222222";
const T1: &str = "33333333-3333-4333-8333-333333333333";

/// A file with one of everything.
fn file() -> String {
    format!(
        r#"# my config
version = 2
theme = "nord" # dark

[ui]
tips = "off"

[policy.prod]
read_only = true # never write

[startup.utc]
dbms = "postgres"
sql = ["SET TIME ZONE 'UTC'"]

[tunnels.jump]
id = "{T1}"
host = "jump"
user = "me"
auth = "agent"

# the first
[[connections]]
id = "{ONE}"
name = "one"
driver = "postgres"
host = "a"
user = "u"
database = "d"

[[connections]]
id = "{TWO}"
name = "two"
driver = "postgres"
host = "b"
user = "u"
database = "d"
policy = "prod"
"#
    )
}

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(tag: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("datarig-merge-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

/// All that a save writes.
fn state(c: &Config) -> (Settings<'_>, Profiles<'_>) {
    let settings = Settings {
        version: c.version,
        language: &c.language,
        icons: c.icons,
        theme: &c.theme,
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
    (settings, profiles)
}

/// A datarig: what it has in memory.
struct Rig {
    cfg: Config,
    path: PathBuf,
}

impl Rig {
    fn open(path: &Path) -> Self {
        let (cfg, e) = load(Some(path.to_path_buf()));
        assert!(e.is_none(), "{e:?}\n{}", std::fs::read_to_string(path).unwrap_or_default());
        Self { cfg, path: path.to_path_buf() }
    }

    /// As the app does: what is saved is what is there, found by its new name from then on.
    fn save(&mut self) -> Result<Saved, Fault> {
        let c = &mut self.cfg;
        let mut base = std::mem::take(&mut c.base);
        let (settings, profiles) = state(c);
        let saved = base.save(&self.path, settings, profiles);
        c.base = base;
        let saved = saved?;
        c.connections.iter_mut().for_each(|c| c.origin = Some(c.name.clone()));
        c.tunnels.iter_mut().for_each(|c| c.origin = Some(c.name.clone()));
        c.sessions.iter_mut().for_each(|c| c.origin = Some(c.name.clone()));
        c.policies.environments_mut().iter_mut().for_each(|c| c.origin = Some(c.name.clone()));
        Ok(saved)
    }

    fn connection(&mut self, name: &str) -> &mut super::super::ConnectionConfig {
        self.cfg.connections.iter_mut().find(|c| c.name == name).unwrap()
    }

    fn copy(&mut self, of: &str, name: &str) {
        let mut c = self.connection(of).clone();
        (c.id, c.name, c.origin) = (ProfileId::new(), name.into(), None);
        self.cfg.connections.push(c);
    }

    fn delete(&mut self, name: &str) {
        self.cfg.connections.retain(|c| c.name != name);
    }
}

/// Two datarigs on one file.
fn two(tag: &str) -> (Dir, Rig, Rig) {
    let d = dir(tag);
    let path = d.0.join("config.toml");
    std::fs::write(&path, file()).unwrap();
    let (a, b) = (Rig::open(&path), Rig::open(&path));
    (d, a, b)
}

fn now(r: &Rig) -> Config {
    Rig::open(&r.path).cfg
}

fn text(r: &Rig) -> String {
    std::fs::read_to_string(&r.path).unwrap()
}

fn names(c: &Config) -> Vec<&str> {
    c.connections.iter().map(|c| c.name.as_str()).collect()
}

/// The save fails with `want`, and the file stays as it was.
fn refused(r: &mut Rig, want: ConfigConflict) {
    let before = text(r);
    let e = r.save().unwrap_err();
    assert_eq!(e.kind, FaultKind::ConfigConflict(Box::new(want)));
    assert_eq!(text(r), before);
}

fn changed(item: ConfigItem, name: &str) -> ConfigConflict {
    ConfigConflict::Changed { item, name: name.into() }
}

fn id(s: &str) -> Option<ProfileId> {
    ProfileId::parse(s)
}

fn conflict_of(r: Result<Saved, Fault>) -> ConfigConflict {
    match r.map_err(|f| f.kind) {
        Err(FaultKind::ConfigConflict(c)) => *c,
        other => panic!("{other:?}"),
    }
}

#[test]
fn what_got_another_name_there_is_not_said_to_be_deleted() {
    let (_d, mut a, mut b) = two("renamed-there");
    b.cfg.sessions[0].name = "zulu".into();
    b.save().unwrap();
    let text = std::fs::read_to_string(&a.path).unwrap();
    a.cfg.sessions.clear();
    assert_eq!(conflict_of(a.save()), changed(ConfigItem::Startup, "utc"));
    assert_eq!(std::fs::read_to_string(&a.path).unwrap(), text);
    // Really deleted there: then it is what was wanted here too.
    std::fs::write(&a.path, text.replace("[startup.zulu]\ndbms = \"postgres\"\nsql = [\"SET TIME ZONE 'UTC'\"]\n", ""))
        .unwrap();
    a.save().unwrap();
}

/// Two datarigs start on a file without ids: each makes its own, and one of them is not saved.
#[test]
fn a_connection_that_got_its_id_there_is_found_by_its_name() {
    let d = dir("ids");
    let path = d.0.join("config.toml");
    let none = file().replace(&format!("id = \"{ONE}\"\n"), "").replace(&format!("id = \"{TWO}\"\n"), "");
    std::fs::write(&path, &none).unwrap();
    let two = || ConfigConflict::Changed { item: ConfigItem::Connection, name: "two".into() };
    for name in ["two", "renamed"] {
        std::fs::write(&path, &none).unwrap();
        let open = || Rig::open(&path);
        let (mut renames, mut deletes, mut other) = (open(), open(), open());
        let there = file().replace("name = \"two\"", &format!("name = \"{name}\""));
        std::fs::write(&path, &there).unwrap();
        renames.connection("two").name = "mine".into();
        assert_eq!(conflict_of(renames.save()), two(), "{name}");
        deletes.delete("two");
        assert_eq!(conflict_of(deletes.save()), two(), "{name}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), there);
        // What has nothing to do with it is saved.
        other.cfg.theme = "dracula".into();
        other.save().unwrap();
    }
}

#[test]
fn a_password_is_saved_only_for_what_this_window_knows() {
    for (what, from, to, gone) in [
        ("another server", "host = \"b\"".to_string(), "host = \"elsewhere\"", false),
        ("another id", format!("id = \"{TWO}\""), "id = \"44444444-4444-4444-8444-444444444444\"", true),
    ] {
        let (_d, mut a, _) = two("password");
        let text = file().replacen(&from, to, 1);
        std::fs::write(&a.path, &text).unwrap();
        a.cfg.base.secret_of(TWO.into());
        let (item, name) = (ConfigItem::Connection, "two".to_string());
        let want = if gone { ConfigConflict::Gone { item, name } } else { ConfigConflict::Changed { item, name } };
        assert_eq!(conflict_of(a.save()), want, "{what}");
        // Only that save: and one for the other connection goes.
        a.save().unwrap();
        a.cfg.base.secret_of(ONE.into());
        a.save().unwrap();
        assert_eq!(std::fs::read_to_string(&a.path).unwrap(), text);
    }
}

#[test]
fn a_check_says_what_a_save_would_and_writes_nothing() {
    let (_d, mut a, _) = two("check");
    let text = file().replacen("host = \"b\"", "host = \"elsewhere\"", 1);
    std::fs::write(&a.path, &text).unwrap();
    let check = |a: &Rig| {
        let (settings, profiles) = state(&a.cfg);
        a.cfg.base.check(&a.path, settings, profiles)
    };
    assert_eq!(check(&a), Ok(()));
    a.connection("two").user = "me".into();
    assert!(check(&a).unwrap_err().is_config_conflict());
    assert_eq!(std::fs::read_to_string(&a.path).unwrap(), text);
}

#[test]
fn a_connect_leaves_what_another_datarig_saved() {
    let (_d, mut a, mut b) = two("connect");
    a.copy("one", "three");
    a.cfg.theme = "dracula".into();
    assert_eq!(a.save().unwrap(), Saved::default());
    let theirs = text(&a);
    b.cfg.last_used = id(TWO);
    assert_eq!(b.save().unwrap(), Saved { foreign: true, replaced: vec![] });
    let c = now(&b);
    assert_eq!(names(&c), ["one", "two", "three"]);
    assert_eq!((c.theme.as_str(), c.last_used), ("dracula", id(TWO)));
    // The one line, and nothing else.
    let rest: Vec<String> = text(&b).lines().filter(|l| !l.starts_with("last_used")).map(str::to_string).collect();
    assert_eq!(rest, theirs.lines().collect::<Vec<_>>());
    // Said once, and a connect elsewhere is no news.
    b.cfg.last_used = id(ONE);
    assert_eq!(b.save().unwrap(), Saved::default());
    a.cfg.last_used = id(TWO);
    assert_eq!(a.save().unwrap(), Saved::default());
}

#[test]
fn a_connect_writes_its_one_line_into_a_file_edited_by_hand() {
    let (_d, mut a, _) = two("hand");
    let edited = format!(
        "{}\n[policy.mine]\nconfirm = \"writes\"\n\n[startup.mine]\ndbms = \"mysql\"\nsql = []\n\n[keymap.explorer]\n",
        file().replace("name = \"two\"", "name = \"zwei\" # mine").replace("\"nord\"", "\"gruvbox\"")
    );
    std::fs::write(&a.path, &edited).unwrap();
    a.cfg.last_used = id(ONE);
    assert!(a.save().unwrap().foreign);
    let rest: Vec<String> = text(&a).lines().filter(|l| !l.starts_with("last_used")).map(str::to_string).collect();
    assert_eq!(rest, edited.lines().collect::<Vec<_>>());
}

#[test]
fn a_connect_alone_writes_nothing_but_its_line() {
    let (_d, mut a, _) = two("alone");
    a.cfg.last_used = id(ONE);
    a.save().unwrap();
    let rest: Vec<String> = text(&a).lines().filter(|l| !l.starts_with("last_used")).map(str::to_string).collect();
    assert_eq!(rest, file().lines().collect::<Vec<_>>(), "the port that the file leaves out is not added");
}

#[test]
fn a_change_touches_its_own_lines_only_and_a_renamed_table_stays_in_its_place() {
    let (_d, mut a, _) = two("lines");
    a.cfg.policies.environments_mut()[0].name = "live".into();
    a.connection("two").policy = Some("live".into());
    a.cfg.sessions[0].name = "zulu".into();
    a.cfg.tunnels[0].name = "hop".into();
    a.connection("one").host = "a2".into();
    a.save().unwrap();
    let want = file()
        .replace("[policy.prod]", "[policy.live]")
        .replace("policy = \"prod\"", "policy = \"live\"")
        .replace("[startup.utc]", "[startup.zulu]")
        .replace("[tunnels.jump]", "[tunnels.hop]")
        .replace("host = \"a\"", "host = \"a2\"");
    assert_eq!(text(&a), want);
}

#[test]
fn different_items_and_settings_of_both_are_kept() {
    let (_d, mut a, mut b) = two("both");
    a.connection("one").host = "a2".into();
    a.cfg.tunnels[0].settings.port = 2222;
    a.cfg.theme = "dracula".into();
    a.save().unwrap();
    b.connection("two").color = Some("red".into());
    b.cfg.sessions[0].sql = vec!["SET x = 1".into()];
    b.cfg.prefs.yank_flash = crate::config::YankFlash::ALL[1];
    b.cfg.folders.insert(&FolderPath::parse("team").unwrap());
    b.save().unwrap();
    let c = now(&a);
    assert_eq!((c.connections[0].host.as_str(), c.connections[1].color.as_deref()), ("a2", Some("red")));
    assert_eq!((c.tunnels[0].settings.port, c.theme.as_str()), (2222, "dracula"));
    assert_eq!(c.sessions[0].sql, ["SET x = 1"]);
    assert_eq!(c.folders.iter().count(), 1);
    let t = text(&a);
    assert!(t.contains("# my config") && t.contains("# never write") && t.contains("# the first"), "{t}");
}

#[test]
fn the_same_item_changed_on_both_sides_is_not_saved() {
    let (_d, mut a, mut b) = two("same");
    // Also in another field: a host of one and an environment of the other are nobody's choice.
    a.connection("two").host = "b2".into();
    a.cfg.tunnels[0].settings.host = "j2".into();
    a.cfg.sessions[0].sql = vec![];
    a.cfg.policies.environments_mut()[0].policy.read_only = false;
    a.save().unwrap();
    b.connection("two").policy = None;
    refused(&mut b, changed(ConfigItem::Connection, "two"));
    b.connection("two").policy = Some("prod".into());
    b.cfg.tunnels[0].settings.port = 23;
    refused(&mut b, changed(ConfigItem::Tunnel, "jump"));
    b.cfg.tunnels[0].settings.port = 22;
    b.cfg.sessions[0].sql = vec!["SET x = 1".into()];
    refused(&mut b, changed(ConfigItem::Startup, "utc"));
    b.cfg.sessions[0].sql = vec!["SET TIME ZONE 'UTC'".into()];
    b.cfg.policies.environments_mut()[0].badge = Some("P".into());
    refused(&mut b, changed(ConfigItem::Environment, "prod"));
    // Undone, the next save works.
    b.cfg.policies.environments_mut()[0].badge = None;
    b.cfg.theme = "dracula".into();
    b.save().unwrap();
    assert_eq!(now(&b).connections[1].host, "b2");
}

#[test]
fn the_same_change_on_both_sides_is_no_conflict() {
    let (_d, mut a, mut b) = two("agree");
    for r in [&mut a, &mut b] {
        r.connection("one").host = "a2".into();
        r.delete("two");
        r.cfg.theme = "dracula".into();
    }
    a.save().unwrap();
    assert_eq!(b.save().unwrap().replaced, vec![]);
    assert_eq!(names(&now(&b)), ["one"]);
}

#[test]
fn a_later_save_still_knows_what_is_theirs() {
    let (_d, mut a, mut b) = two("later");
    a.connection("one").host = "a2".into();
    a.copy("one", "three");
    a.save().unwrap();
    b.cfg.last_used = id(TWO);
    b.save().unwrap();
    b.cfg.theme = "dracula".into();
    b.save().unwrap();
    assert_eq!(names(&now(&b)), ["one", "two", "three"]);
    b.connection("one").user = "v".into();
    refused(&mut b, changed(ConfigItem::Connection, "one"));
    b.connection("one").user = "u".into();
    // An item changed here is known as it was written, and only as that.
    b.connection("two").host = "b2".into();
    b.save().unwrap();
    b.connection("two").host = "b3".into();
    b.save().unwrap();
    assert_eq!(now(&b).connections[1].host, "b3");
    let other = text(&b).replace("\"b3\"", "\"b4\"");
    std::fs::write(&b.path, other).unwrap();
    b.connection("two").host = "b5".into();
    refused(&mut b, changed(ConfigItem::Connection, "two"));
}

#[test]
fn deleted_things_stay_deleted_and_changed_ones_are_not_deleted() {
    let (_d, mut a, mut b) = two("delete");
    a.delete("one");
    a.save().unwrap();
    // Deleted there, untouched here.
    b.cfg.theme = "dracula".into();
    b.save().unwrap();
    assert_eq!(names(&now(&b)), ["two"]);
    // Deleted there, changed here.
    b.connection("one").host = "x".into();
    refused(&mut b, ConfigConflict::Gone { item: ConfigItem::Connection, name: "one".into() });
    b.connection("one").host = "a".into();
    // Deleted here, and it does not come back.
    b.delete("two");
    b.save().unwrap();
    assert!(names(&now(&b)).is_empty());
    let (_d, mut a, mut b) = two("delete-changed");
    a.connection("two").host = "b2".into();
    a.save().unwrap();
    b.delete("two");
    refused(&mut b, changed(ConfigItem::Connection, "two"));
}

#[test]
fn renames_stay_and_the_same_new_name_is_refused() {
    let (_d, mut a, mut b) = two("rename");
    a.connection("one").name = "uno".into();
    a.cfg.tunnels[0].name = "hop".into();
    a.cfg.policies.environments_mut()[0].name = "live".into();
    a.connection("two").policy = Some("live".into());
    a.save().unwrap();
    b.cfg.last_used = id(ONE);
    b.save().unwrap();
    let c = now(&b);
    assert_eq!(names(&c), ["uno", "two"]);
    assert_eq!((c.tunnels[0].name.as_str(), c.policies.environments()[0].name.as_str()), ("hop", "live"));
    assert!(text(&b).contains("# never write"), "the comments of a renamed table");
    let taken = |item, name: &str| ConfigConflict::Taken { item, name: name.into() };
    b.copy("one", "Uno");
    refused(&mut b, taken(ConfigItem::Connection, "Uno"));
    b.delete("Uno");
    let mut e = policy::Environment::new("live", policy::Policy::default());
    e.badge = Some("L".into());
    b.cfg.policies.environments_mut().push(e);
    refused(&mut b, taken(ConfigItem::Environment, "live"));
    b.cfg.policies.environments_mut().pop();
    let mut t = b.cfg.tunnels[0].clone();
    (t.id, t.name, t.origin) = (crate::profile::tunnel::TunnelId::new(), "hop".into(), None);
    b.cfg.tunnels.push(t);
    refused(&mut b, taken(ConfigItem::Tunnel, "hop"));
}

#[test]
fn nothing_ends_up_naming_what_is_not_there() {
    let missing = |item, name: &str, user: &str| ConfigConflict::Missing { item, name: name.into(), user: user.into() };
    // Used here, renamed or deleted there.
    let (_d, mut a, mut b) = two("names");
    a.cfg.policies.environments_mut()[0].name = "live".into();
    a.connection("two").policy = Some("live".into());
    a.cfg.tunnels.clear();
    a.cfg.sessions.clear();
    a.save().unwrap();
    b.connection("one").policy = Some("prod".into());
    refused(&mut b, missing(ConfigItem::Environment, "prod", "one"));
    b.connection("one").policy = None;
    b.connection("one").tunnel = Some("jump".into());
    refused(&mut b, missing(ConfigItem::Tunnel, "jump", "one"));
    b.connection("one").tunnel = None;
    b.connection("one").session = crate::profile::session::SessionRef::Named("utc".into());
    refused(&mut b, missing(ConfigItem::Startup, "utc", "one"));
    // Deleted here, used by one added there.
    let (_d, mut a, mut b) = two("names-back");
    a.copy("two", "three");
    a.save().unwrap();
    b.cfg.policies.environments_mut().clear();
    refused(&mut b, missing(ConfigItem::Environment, "prod", "three"));
    // One that this side left without its environment, knowingly, does not stop later saves.
    let (_d, mut a, mut b) = two("names-known");
    b.cfg.policies.environments_mut().clear();
    b.save().unwrap();
    a.cfg.theme = "dracula".into();
    a.save().unwrap();
    b.cfg.last_used = id(ONE);
    b.save().unwrap();
}

/// Each side's change is fine, and together a connection would be protected less than either meant.
#[test]
fn a_connection_never_gets_rules_that_its_side_did_not_see() {
    let loose = |a: &mut Rig| {
        a.cfg.policies.environments_mut()[0].policy.read_only = false;
        a.cfg.policies.environments_mut()[0].badge = Some("X".into());
    };
    // Made or changed here, under an environment that was changed there.
    let (_d, mut a, mut b) = two("rules");
    loose(&mut a);
    a.save().unwrap();
    b.copy("two", "three");
    refused(&mut b, changed(ConfigItem::Environment, "prod"));
    b.delete("three");
    b.connection("two").host = "x".into();
    refused(&mut b, changed(ConfigItem::Environment, "prod"));
    b.connection("two").host = "b".into();
    b.connection("one").host = "x".into();
    b.save().unwrap();
    // The name given to another one there.
    let (_d, mut a, mut b) = two("rules-swapped");
    a.cfg.policies.environments_mut()[0].name = "old".into();
    a.connection("two").policy = Some("old".into());
    a.save().unwrap();
    a.cfg.policies.insert("prod", policy::Policy::default());
    a.save().unwrap();
    b.copy("two", "three");
    refused(&mut b, changed(ConfigItem::Environment, "prod"));
    // The default rules, for a connection without an environment.
    let (_d, mut a, mut b) = two("rules-default");
    let strict = policy::Policy { read_only: true, ..policy::Policy::default() };
    a.cfg.policies.insert(policy::DEFAULT, strict.clone());
    a.save().unwrap();
    b.copy("two", "with");
    b.save().unwrap();
    b.copy("one", "without");
    refused(&mut b, changed(ConfigItem::DefaultRules, "default"));
    // A tunnel that leads elsewhere.
    let (_d, mut a, mut b) = two("rules-tunnel");
    a.cfg.tunnels[0].settings.host = "elsewhere".into();
    a.save().unwrap();
    b.connection("one").tunnel = Some("jump".into());
    refused(&mut b, changed(ConfigItem::Tunnel, "jump"));
    // The other way round: put under it there, and changed (or first made) here.
    let (_d, mut a, mut b) = two("rules-back");
    a.copy("two", "three");
    a.copy("one", "bare");
    a.connection("bare").policy = Some("lab".into());
    a.save().unwrap();
    loose(&mut b);
    refused(&mut b, changed(ConfigItem::Connection, "three"));
    b.cfg.policies = now(&a).policies;
    b.cfg.policies.insert("lab", policy::Policy::default());
    refused(&mut b, changed(ConfigItem::Connection, "bare"));
    let (_d, mut a, mut b) = two("rules-back-default");
    b.cfg.policies.insert(policy::DEFAULT, strict);
    b.save().unwrap();
    a.copy("one", "three");
    refused(&mut a, changed(ConfigItem::DefaultRules, "default"));
}

#[test]
fn after_the_migration_nothing_looks_changed_that_is_not() {
    let d = dir("migrated");
    let path = d.0.join("config.toml");
    let bare = file().replace("sql = [\"SET TIME ZONE 'UTC'\"]\n", "").replace(&format!("id = \"{ONE}\"\n"), "");
    std::fs::write(&path, &bare).unwrap();
    let mut a = Rig::open(&path);
    assert!(a.cfg.needs_migration());
    let store = crate::secret::MemoryStore::new();
    let report = crate::migrate::run(&store, &store, crate::migrate::Input::new(&a.cfg));
    assert_eq!(report.save_failed, None);
    a.cfg.base = report.base;
    let edited = text(&a).replace("[startup.utc]\ndbms = \"postgres\"", "[startup.utc]\ndbms = \"mysql\"");
    std::fs::write(&path, &edited).unwrap();
    a.cfg.last_used = id(TWO);
    a.save().unwrap();
    assert_eq!(text(&a).replace(&format!("last_used = \"{TWO}\"\n"), ""), edited);
}

#[test]
fn a_setting_picked_here_wins_and_the_other_is_told() {
    let (_d, mut a, mut b) = two("setting");
    a.cfg.theme = "dracula".into();
    a.cfg.prefs.tips = Default::default();
    a.save().unwrap();
    b.cfg.theme = "gruvbox".into();
    b.cfg.prefs.tips = crate::config::Tips::UntilUsed;
    let replaced = vec![("theme".to_string(), Some("dracula".to_string())), ("ui.tips".to_string(), None)];
    assert_eq!(b.save().unwrap(), Saved { foreign: true, replaced });
    let c = now(&b);
    assert_eq!((c.theme.as_str(), c.prefs.tips.as_str()), ("gruvbox", "until_used"));
    assert!(text(&b).contains("# dark"), "{}", text(&b));
}

#[test]
fn a_setting_that_protects_is_not_undone() {
    let (_d, mut a, mut b) = two("protect");
    let mut rules = a.cfg.policies.default_rules().clone();
    rules.read_only = true;
    a.cfg.policies.insert(policy::DEFAULT, rules.clone());
    a.cfg.default_source = crate::secret::DefaultSource::Kind(crate::secret::SourceKind::Prompt);
    a.save().unwrap();
    let old = b.cfg.policies.clone();
    (rules.read_only, rules.confirm) = (false, policy::Confirm::Writes);
    b.cfg.policies.insert(policy::DEFAULT, rules);
    refused(&mut b, changed(ConfigItem::DefaultRules, "default"));
    b.cfg.policies = old;
    b.cfg.default_source = crate::secret::DefaultSource::Kind(crate::secret::SourceKind::File);
    refused(&mut b, changed(ConfigItem::Setting, "secrets.default_source"));
}

#[test]
fn the_last_used_profile_is_written_only_when_it_is_there() {
    let (_d, mut a, mut b) = two("last");
    a.delete("one");
    a.cfg.last_used = id(TWO);
    a.save().unwrap();
    let before = text(&a);
    b.cfg.last_used = id(ONE);
    b.save().unwrap();
    assert_eq!(text(&b), before);
}

#[test]
fn a_file_that_cannot_be_read_now_is_left_alone() {
    let (_d, mut a, _) = two("unreadable");
    for (bad, want) in [
        ("theme = \"no", FaultKind::Toml { line: Some(1) }),
        ("", FaultKind::ConfigEmptied),
        ("\n", FaultKind::ConfigEmptied),
    ] {
        std::fs::write(&a.path, bad).unwrap();
        a.cfg.last_used = id(ONE);
        assert_eq!(a.save().unwrap_err().kind, want, "{bad:?}");
        assert_eq!(text(&a), bad);
    }
    // Put back, it is saved.
    std::fs::write(&a.path, file()).unwrap();
    a.save().unwrap();
    // Deleted: all that is known here is written again.
    std::fs::remove_file(&a.path).unwrap();
    a.cfg.theme = "dracula".into();
    a.save().unwrap();
    assert_eq!(names(&now(&a)), ["one", "two"]);
    assert!(text(&a).contains("# the first"));
}

#[test]
fn what_this_version_does_not_know_stays() {
    let (_d, mut a, _) = two("unknown");
    let newer = file()
        .replace("host = \"a\"", "host = \"a\"\nshiny = { a = 1.5 }")
        .replace("[ui]", "[holograms]\non = true\n\n[ui]\nsmell = 3");
    std::fs::write(&a.path, &newer).unwrap();
    a.connection("two").host = "b2".into();
    a.cfg.theme = "dracula".into();
    a.save().unwrap();
    let t = text(&a);
    assert!(
        t.contains("shiny = { a = 1.5 }") && t.contains("[holograms]\non = true") && t.contains("smell = 3"),
        "{t}"
    );
    assert!(t.contains("host = \"b2\"") && t.contains("theme = \"dracula\" # dark"), "{t}");
}

#[test]
fn other_forms_of_the_same_tables_are_merged_too() {
    let d = dir("forms");
    let path = d.0.join("config.toml");
    let odd = format!(
        "policy = {{ prod = {{ read_only = true }} }}\ntunnels.jump = {{ id = \"{T1}\", host = \"jump\", user = \"me\", auth = \"agent\" }}\n\
         connections = [{{ id = \"{ONE}\", name = \"one\", driver = \"postgres\", host = \"a\", user = \"u\", database = \"d\" }}]\n\
         version = 2\n\n[sessions.utc]\ndbms = \"postgres\"\nsql = []\n"
    );
    std::fs::write(&path, &odd).unwrap();
    let (mut a, mut b) = (Rig::open(&path), Rig::open(&path));
    std::fs::write(&path, format!("{odd}\n[ui]\ntips = \"off\"\n")).unwrap();
    a.connection("one").host = "a2".into();
    a.cfg.tunnels[0].settings.port = 23;
    a.cfg.policies.environments_mut()[0].badge = Some("P".into());
    a.cfg.sessions[0].sql = vec!["SET x = 1".into()];
    a.save().unwrap();
    b.copy("one", "three");
    b.save().unwrap();
    let c = now(&a);
    assert_eq!(names(&c), ["one", "three"]);
    assert_eq!((c.connections[0].host.as_str(), c.tunnels[0].settings.port), ("a2", 23));
    assert_eq!(c.policies.environments()[0].badge.as_deref(), Some("P"));
    assert_eq!(c.sessions[0].sql, ["SET x = 1"]);
}

#[cfg(unix)]
#[test]
fn a_link_a_read_only_file_and_a_read_only_folder() {
    use std::os::unix::fs::PermissionsExt;
    let (d, mut a, _) = two("link");
    let link = d.0.join("sub").join("link.toml");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink("../config.toml", &link).unwrap();
    std::fs::set_permissions(&a.path, std::fs::Permissions::from_mode(0o440)).unwrap();
    let mut b = Rig::open(&link);
    a.copy("one", "three");
    a.save().unwrap();
    b.copy("one", "four");
    b.save().unwrap();
    assert_eq!(names(&now(&a)), ["one", "two", "three", "four"]);
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
    assert_eq!(std::fs::metadata(&a.path).unwrap().permissions().mode() & 0o777, 0o440);
    std::fs::set_permissions(&d.0, std::fs::Permissions::from_mode(0o500)).unwrap();
    a.cfg.theme = "dracula".into();
    let e = a.save().map(drop);
    std::fs::set_permissions(&d.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    // (Root writes there all the same.)
    if let Err(e) = e {
        assert_eq!(e.kind, FaultKind::Io(std::io::ErrorKind::PermissionDenied));
        a.save().unwrap();
    }
    assert_eq!(now(&a).theme, "dracula");
}

// ── every key ───────────────────────────────────────────────────────────────

/// Two values for each key of the file, none of them its default (with two values in all, the
/// default is one of them).
const VALUES: &[(&str, &str, &str, &str)] = &[
    ("", "language", r#""ko""#, r#""auto""#),
    ("", "icons", r#""on""#, r#""off""#),
    ("", "theme", r#""nord""#, r#""dracula""#),
    ("", "idle_disconnect", r#""5m""#, r#""1h""#),
    ("", "lock_wait", r#""5s""#, r#""1m""#),
    ("", "folders", r#"["work", "work/prod"]"#, r#"["home"]"#),
    ("", "last_used", ONE_, TWO_),
    ("", "detail_view", r#""statusbar""#, r#""panel""#),
    ("", "clipboard", r#""system""#, r#""osc52""#),
    ("", "copy_header", r#""on""#, r#""off""#),
    ("", "copy_format", r#""csv""#, r#""json""#),
    ("", "osc52_max_bytes", "5000", "7000"),
    ("editor", "cursor_shape", r#""off""#, r#""on""#),
    ("editor", "clipboard", r#""off""#, r#""on""#),
    ("editor", "format_keyword_case", r#""upper""#, r#""lower""#),
    ("editor", "format_indent", "2", "4"),
    ("editor", "completion_delay_ms", "0", "250"),
    ("editor", "auto_pairs", r#""on""#, r#""off""#),
    ("editor", "soft_tab_backspace", r#""off""#, r#""on""#),
    ("editor", "run_hints", r#""off""#, r#""on""#),
    ("explorer", "size_heat", "5", r#""off""#),
    ("ui", "yank_flash", r#""off""#, r#""on""#),
    ("ui", "animations", r#""on""#, r#""off""#),
    ("ui", "tips", r#""until_used""#, r#""off""#),
    ("ui", "changes_view", r#""sql""#, r#""list""#),
    ("ui", "background", r#""terminal""#, r#""theme""#),
    ("edit", "paste_null", r#""NULL""#, r#""none""#),
    ("history", "filters", r#""off""#, "true"),
    ("grid", "cell_colors", r#""off""#, r#""type""#),
    ("results", "count_timeout", r#""2m""#, r#""off""#),
    ("updates", "check", r#""off""#, r#""on""#),
    ("updates", "whats_new", r#""off""#, r#""on""#),
    ("monitor", "interval", r#""5s""#, r#""60s""#),
    ("secrets", "default_source", r#""file""#, r#""prompt""#),
    ("secrets", "macos_keychain_access", r#""security_tool""#, r#""direct""#),
    ("commands", "position", r#""bottom""#, r#""popup""#),
    ("connections", "name", r#""uno""#, r#""eins""#),
    ("connections", "driver", r#""mysql""#, r#""sqlserver""#),
    ("connections", "host", r#""h1""#, r#""h2""#),
    ("connections", "port", "1111", "2222"),
    ("connections", "user", r#""u1""#, r#""u2""#),
    ("connections", "password", r#""p1""#, r#""p2""#),
    ("connections", "database", r#""d1""#, r#""d2""#),
    ("connections", "path", r#""/f1""#, r#""/f2""#),
    ("connections", "sslmode", r#""require""#, r#""verify-full""#),
    ("connections", "sslrootcert", r#""/r1""#, r#""/r2""#),
    ("connections", "sslcert", r#""/c1""#, r#""/c2""#),
    ("connections", "sslkey", r#""/k1""#, r#""/k2""#),
    ("connections", "dsn", r#""postgres://u@h/d?a=1""#, r#""postgres://u@h/e?a=1""#),
    ("connections", "folder", r#""work""#, r#""home""#),
    ("connections", "color", r#""red""#, r##""#112233""##),
    ("connections", "icon", r#""leaf""#, r#""cloud""#),
    ("connections", "policy", r#""env""#, r#""env2""#),
    ("connections", "password_source", r#""command""#, r#""env""#),
    ("connections", "password_command", r#""get 1""#, r#""get 2""#),
    ("connections", "password_env", r#""PW1""#, r#""PW2""#),
    ("connections", "statement_cache", "false", "true"),
    ("connections", "server_public_key_file", r#""/s1""#, r#""/s2""#),
    ("connections", "allow_public_key_retrieval", "true", "false"),
    ("connections", "tunnel", r#""hop""#, r#""hop2""#),
    ("connections", "startup", r#""pre""#, r#""none""#),
    ("connections", "startup_sql", r#"["SET a = 1"]"#, r#"["SET a = 1", "SET b = 2"]"#),
    ("connections.ssh", "enabled", "true", "false"),
    ("connections.ssh", "host", r#""h1""#, r#""h2""#),
    ("connections.ssh", "port", "1111", "2222"),
    ("connections.ssh", "user", r#""u1""#, r#""u2""#),
    ("connections.ssh", "auth", r#""password""#, r#""agent""#),
    ("connections.ssh", "key_file", r#""/k1""#, r#""/k2""#),
    ("connections.ssh", "secret_source", r#""command""#, r#""env""#),
    ("connections.ssh", "secret_command", r#""get 1""#, r#""get 2""#),
    ("connections.ssh", "secret_env", r#""S1""#, r#""S2""#),
    ("connections.ssh", "keepalive", "0", "33"),
    ("connections.ssh", "timeout", "3", "33"),
    ("policy.<env>", "paging", r#""hold""#, r#""no_hold""#),
    ("policy.<env>", "paging_idle_timeout", r#""5m""#, r#""off""#),
    ("policy.<env>", "spill_limit", r#""2GB""#, "0"),
    ("policy.<env>", "read_only", "true", "false"),
    ("policy.<env>", "read_only_functions", r#"["f"]"#, r#"["f", "s.g"]"#),
    ("policy.<env>", "read_only_extensions", r#"["postgis"]"#, r#"["pgcrypto"]"#),
    ("policy.<env>", "confirm", r#""writes""#, r#""destructive""#),
    ("policy.<env>", "commit", r#""manual""#, r#""auto""#),
    ("policy.<env>", "tx_idle_warning", r#""1m""#, r#""off""#),
    ("policy.<env>", "tx_idle_rollback", r#""1m""#, r#""off""#),
    ("policy.<env>", "idle_disconnect", r#""5m""#, r#""off""#),
    ("policy.<env>", "lock_wait", r#""5s""#, r#""off""#),
    ("policy.<env>", "startup", r#"{ postgres = "pre" }"#, r#"{ postgres = "pre", mysql = "my" }"#),
    ("policy.<env>", "color", r#""red""#, r#""blue""#),
    ("policy.<env>", "badge", r#""B1""#, r#""B2""#),
    ("tunnels.<name>", "host", r#""h1""#, r#""h2""#),
    ("tunnels.<name>", "port", "1111", "2222"),
    ("tunnels.<name>", "user", r#""u1""#, r#""u2""#),
    ("tunnels.<name>", "auth", r#""password""#, r#""agent""#),
    ("tunnels.<name>", "key_file", r#""/k1""#, r#""/k2""#),
    ("tunnels.<name>", "secret_source", r#""command""#, r#""env""#),
    ("tunnels.<name>", "secret_command", r#""get 1""#, r#""get 2""#),
    ("tunnels.<name>", "secret_env", r#""S1""#, r#""S2""#),
    ("tunnels.<name>", "keepalive", "0", "33"),
    ("tunnels.<name>", "timeout", "3", "33"),
    ("startup.<name>", "dbms", r#""mysql""#, r#""sqlite""#),
    ("startup.<name>", "sql", r#"["SET a = 1"]"#, r#"["SET a = 1", "SET b = 2"]"#),
];
const ONE_: &str = "\"11111111-1111-4111-8111-111111111111\"";
const TWO_: &str = "\"22222222-2222-4222-8222-222222222222\"";

/// Keys datarig reads and has nothing that changes them, and the ones that tell items apart.
const NOT_CHANGED: &[(&str, &str)] = &[
    ("", "version"),
    ("", "page_size"),
    ("", "result_window_rows"),
    ("", "spill_limit"),
    ("connections", "id"),
    ("tunnels.<name>", "id"),
    ("keymap.<context>", "\"<keys>\""),
];

/// A file in which the keys have the values `v` gives them (`None`: left out).
fn written(v: &dyn Fn(&str, &str) -> Option<String>) -> String {
    let keys = |table: &str, always: &str| {
        let mut out = String::from(always);
        for (_, key, ..) in VALUES.iter().filter(|x| x.0 == table) {
            if let Some(v) = v(table, key) {
                out += &format!("{key} = {v}\n");
            }
        }
        out
    };
    let mut out = keys("", "version = 2\n");
    for t in
        ["editor", "explorer", "ui", "edit", "history", "grid", "results", "updates", "monitor", "secrets", "commands"]
    {
        out += &keys(t, &format!("[{t}]\n"));
    }
    out += &keys("policy.<env>", "[policy.env]\n");
    out += "[policy.env2]\nread_only = true\n";
    out += &keys("startup.<name>", "[startup.pre]\n");
    out += "[startup.my]\ndbms = \"mysql\"\nsql = []\n";
    out += &keys("tunnels.<name>", &format!("[tunnels.hop]\nid = \"{T1}\"\n"));
    out +=
        "[tunnels.hop2]\nid = \"44444444-4444-4444-8444-444444444444\"\nhost = \"h\"\nuser = \"u\"\nauth = \"agent\"\n";
    out += &keys("connections", &format!("[[connections]]\nid = \"{ONE}\"\n"));
    let ssh = keys("connections.ssh", "");
    if !ssh.is_empty() {
        out += &format!("[connections.ssh]\n{ssh}");
    }
    out + &format!(
        "[[connections]]\nid = \"{TWO}\"\nname = \"two\"\ndriver = \"postgres\"\nhost = \"b\"\nuser = \"u\"\ndatabase = \"d\"\n"
    )
}

/// What the file sets, as datarig has it in memory. (Environments and presets get a number of their
/// own each time they are read; `origin` is the name in the file.)
fn memory(c: &Config) -> String {
    let all = format!(
        "{:?}",
        (
            (&c.language, c.icons, &c.theme, c.default_source, c.prefs, c.last_used),
            (&c.connections, &c.tunnels, &c.sessions, &c.policies, &c.folders),
            // What `Debug` hides.
            c.connections
                .iter()
                .map(|c| (&c.password, &c.dsn, &c.password_command, &c.password_env))
                .collect::<Vec<_>>(),
            c.connections
                .iter()
                .filter_map(|c| c.ssh.as_ref())
                .chain(c.tunnels.iter().map(|t| &t.settings))
                .map(|s| (&s.secret_command, &s.secret_env))
                .collect::<Vec<_>>(),
        )
    );
    let mut out = String::new();
    let mut rest = all.as_str();
    while let Some(i) =
        ["EnvironmentId(", "SessionPresetId("].iter().filter_map(|m| rest.find(m).map(|i| i + m.len())).min()
    {
        out += &rest[..i];
        rest = rest[i..].trim_start_matches(|c: char| c.is_ascii_digit());
    }
    out + rest
}

/// Every key of the file, changed, set to another value, and left out again (back at its default,
/// or emptied): what is read back is what was set. In a file that has every other key, and in one
/// that has none; key by key in a file read anew each time, and all in one go of saves.
#[test]
fn every_key_comes_back_as_it_was_left() {
    use crate::config::doc::{KEYS, Kind};
    let documented: BTreeSet<(&str, &str)> =
        KEYS.iter().filter(|k| k.kind == Kind::Key).map(|k| (k.table, k.key)).collect();
    let listed: BTreeSet<(&str, &str)> = VALUES.iter().map(|v| (v.0, v.1)).chain(NOT_CHANGED.iter().copied()).collect();
    assert_eq!(documented, listed, "a key without values here: add it to VALUES (or to NOT_CHANGED)");
    // The kinds of connection: a server's by its address, by a connection string, and a file's.
    let address = ["host", "port", "user", "database", "sslmode"];
    let kinds: [(&str, &[&str]); 3] = [("server", &["dsn", "path"]), ("dsn", &address), ("file", &address)];
    let (mut tried, mut saves) = (BTreeSet::new(), 0);
    for (kind, without) in kinds {
        let without = |t: &str, k: &str| {
            t == "connections" && (without.contains(&k) || k == "path" && kind == "dsn" || k == "dsn" && kind == "file")
        };
        for full in [true, false] {
            // What a file cannot do without.
            let least = |t: &str, k: &str| match (t, k) {
                ("connections", "driver") if kind == "file" => Some("\"sqlite\"".to_string()),
                ("connections", "path") if kind == "file" => Some("\"/f\"".into()),
                ("connections", "driver" | "name") | ("connections.ssh", "host" | "user") => {
                    Some("\"postgres\"".into())
                }
                ("tunnels.<name>", "host" | "user") => Some("\"x\"".into()),
                ("connections.ssh" | "tunnels.<name>", "auth") => Some("\"agent\"".into()),
                ("startup.<name>", "dbms") => Some("\"postgres\"".into()),
                _ => None,
            };
            let others = |t: &str, k: &str| {
                let one = || VALUES.iter().find(|v| (v.0, v.1) == (t, k)).map(|v| v.2.to_string());
                if without(t, k) { None } else { least(t, k).or_else(|| one().filter(|_| full)) }
            };
            let mut lasting: Option<(Base, String)> = None;
            // (Another kind of connection changes nothing for the rest of the file.)
            let concerned = |t: &str| kind == "server" || t == "connections";
            for (table, key, one, two) in VALUES.iter().filter(|v| concerned(v.0) && !without(v.0, v.1)) {
                let file = |state: Option<&str>| {
                    written(&|t, k| if (t, k) == (*table, *key) { state.map(str::to_string) } else { others(t, k) })
                };
                let states: Vec<Option<&str>> = [None, Some(*one), Some(*two)]
                    .into_iter()
                    .filter(|s| super::super::parse(&file(*s)).is_ok())
                    .collect();
                let distinct: BTreeSet<String> =
                    states.iter().map(|s| memory(&super::super::parse(&file(*s)).unwrap())).collect();
                if distinct.len() > 1 {
                    tried.insert((*table, *key));
                }
                // (Without a file: the text goes from one save to the next.)
                let mut turn = |(base, text): (Base, String), to: Option<&str>| {
                    let want = super::super::parse(&file(to)).unwrap();
                    let (settings, profiles) = state(&want);
                    let what = format!("{kind} full={full} [{table}] {key} -> {to:?}");
                    let (text, base, _) =
                        base.next(Some(&text), settings, profiles).unwrap_or_else(|e| panic!("{what}: {e:?}"));
                    let back = super::super::parse(&text).unwrap_or_else(|e| panic!("{what}: {e:?}\n{text}"));
                    assert_eq!(memory(&back), memory(&want), "{what}\n{text}");
                    saves += 1;
                    (base, text)
                };
                let open = |text: String| (Base::of(&text, &super::super::parse(&text).unwrap()), text);
                for from in &states {
                    for to in states.iter().filter(|s| *s != from) {
                        turn(open(file(*from)), *to);
                    }
                }
                // One datarig that goes on, from what the key before left.
                let mut rig = lasting.take().unwrap_or_else(|| open(file(states[0])));
                for to in states.iter().chain(states.first()) {
                    rig = turn(rig, *to);
                }
                lasting = Some(rig);
            }
        }
    }
    let never: Vec<_> = VALUES.iter().filter(|v| !tried.contains(&(v.0, v.1))).map(|v| (v.0, v.1)).collect();
    assert!(never.is_empty(), "changed nothing: {never:?}");
    assert!(saves > 1000, "{saves}");
}

/// The startup SQL that a connection gets from its environment is one step further away.
#[test]
fn startup_sql_behind_an_environment_is_looked_at_too() {
    let with = |more: &str| file().replace("read_only = true # never write\n", &format!("read_only = true\n{more}"));
    let there = with("startup = { postgres = \"utc\" }\n").replace("'UTC'", "'Asia/Seoul'");
    for (tag, mine, is_refused) in [
        ("behind", "startup = { postgres = \"utc\" }\n", true),
        // For another database, it is not the connection's.
        ("behind-other", "startup = { mysql = \"utc\" }\n", false),
    ] {
        let (_d, a, _) = two(tag);
        std::fs::write(&a.path, with(mine)).unwrap();
        let mut a = Rig::open(&a.path);
        std::fs::write(&a.path, there.replace("startup = { postgres = \"utc\" }\n", mine)).unwrap();
        a.connection("two").host = "x".into();
        if is_refused {
            refused(&mut a, changed(ConfigItem::Startup, "utc"));
            // Its own choice comes first.
            a.connection("two").session = crate::profile::session::SessionRef::Off;
        }
        a.save().unwrap();
    }
    // The other way round: put under the environment there, and the startup SQL changed here.
    let (_d, a, _) = two("behind-back");
    std::fs::write(&a.path, with("startup = { postgres = \"utc\" }\n")).unwrap();
    let (mut a, mut b) = (Rig::open(&a.path), Rig::open(&a.path));
    a.copy("two", "three");
    a.save().unwrap();
    b.cfg.sessions[0].sql = vec!["SET TIME ZONE 'Asia/Seoul'".into()];
    refused(&mut b, changed(ConfigItem::Connection, "three"));
}

#[test]
fn a_password_goes_with_the_connection_and_its_tunnel_as_shown() {
    let text = file().replacen("host = \"a\"\n", "host = \"a\"\ntunnel = \"jump\"\n", 1);
    let d = dir("shows");
    let path = d.0.join("config.toml");
    std::fs::write(&path, &text).unwrap();
    let rig = Rig::open(&path);
    let of = |cfg: &Config, id: &str| {
        let (settings, profiles) = state(cfg);
        rig.cfg.base.shows(&path, id, settings, profiles).is_ok()
    };
    let shows = |id: &str| of(&rig.cfg, id);
    let all = || [ONE, TWO, T1].map(shows);
    assert_eq!(all(), [true; 3]);
    for (from, to, want) in [
        ("host = \"a\"", "host = \"x\"", [false, true, true]),
        ("host = \"jump\"", "host = \"x\"", [false, true, false]),
        ("read_only = true", "read_only = false", [true; 3]),
        ("theme = \"nord\"", "theme = \"dracula\"", [true; 3]),
        (TWO, "44444444-4444-4444-8444-444444444444", [true, false, true]),
        ("version = 2", "version = ", [false; 3]),
    ] {
        std::fs::write(&path, text.replacen(from, to, 1)).unwrap();
        assert_eq!(all(), want, "{to}");
    }
    assert!(!shows("44444444-4444-4444-8444-444444444444"), "not one of this process");
    // Changed or made here, and not saved.
    std::fs::write(&path, &text).unwrap();
    let mut here = rig.cfg.clone();
    here.connections[1].host = "x".into();
    here.tunnels[0].settings.host = "x".into();
    here.connections.push(super::super::ConnectionConfig { id: ProfileId::new(), ..here.connections[0].clone() });
    let new = here.connections[2].id.to_string();
    std::fs::remove_file(&path).unwrap();
    assert_eq!([ONE, TWO, T1, new.as_str()].map(|id| of(&here, id)), [false; 4]);
    assert_eq!(all(), [true; 3], "it is written again with all of them");
}

// ── a file read in part ─────────────────────────────────────────────────────

/// [`file`] with something unknown in every place there is.
fn newer() -> String {
    file()
        .replace("theme = \"nord\" # dark\n", "theme = \"nord\" # dark\npage_size = 0 # any\nicons = \"sometimes\"\n")
        .replace("[ui]\n", "[holograms]\non = true\n\n[ui.grid2]\nwide = [1, 2]\n\n[ui]\nsmell  =  3 # odd\n")
        .replace(
            "read_only = true # never write\n",
            "read_only = true # never write\nmask = [ \"mail\" ] # new\n\n[policy.prod.startup]\npostgres = \"utc\"\noracle = \"ora\" # new too\n",
        )
        .replace("dbms = \"postgres\"\n", "dbms = \"postgres\"\nwhen = \"first\"\n")
        .replace("host = \"jump\"\n", "host = \"jump\"\ncertificate = \"c\"\n")
        .replace("host = \"a\"\n", "host = \"a\"\nproxy = { kind = \"socks\" } # by hand\n")
}

fn in_part(path: &Path) -> Rig {
    let mut cfg = part::read(&std::fs::read_to_string(path).unwrap()).unwrap().config;
    (cfg.path, cfg.exists) = (Some(path.to_path_buf()), true);
    Rig { cfg, path: path.to_path_buf() }
}

fn newer_rig(tag: &str) -> (Dir, Rig) {
    let d = dir(tag);
    let path = d.0.join("config.toml");
    std::fs::write(&path, newer()).unwrap();
    let r = in_part(&path);
    (d, r)
}

/// The lines that `after` lacks and has more than `before`, each in the order of its file.
fn lines(before: &str, after: &str) -> (Vec<String>, Vec<String>) {
    let less = |a: &str, b: &str| {
        let mut b: Vec<&str> = b.lines().collect();
        let mut out = Vec::new();
        for l in a.lines() {
            match b.iter().position(|x| *x == l) {
                Some(i) => drop(b.remove(i)),
                None => out.push(l.to_string()),
            }
        }
        out
    };
    (less(before, after), less(after, before))
}

fn keys(r: &Rig) -> Vec<(&str, &part::Effect)> {
    r.cfg.base.unread().iter().map(|u| (u.key.as_str(), &u.effect)).collect()
}

/// What can be done here: its name, the change, the lines that go and those that come.
type Deed = (&'static str, fn(&mut Rig), &'static [&'static str], &'static [&'static str]);

const DEEDS: [Deed; 9] = [
    ("a connect", |r| r.cfg.last_used = id(TWO), &[], &["last_used = \"22222222-2222-4222-8222-222222222222\""]),
    ("a setting", |r| r.cfg.theme = "dracula".into(), &["theme = \"nord\" # dark"], &["theme = \"dracula\" # dark"]),
    (
        "a setting that was not understood",
        |r| r.cfg.icons = super::super::IconsSetting::On,
        &["icons = \"sometimes\""],
        &["icons = \"on\""],
    ),
    ("an edit", |r| r.connection("one").host = "z".into(), &["host = \"a\""], &["host = \"z\""]),
    ("a move", |r| r.connection("one").folder = Some("f".into()), &[], &["folder = \"f\""]),
    (
        "another name for an environment",
        |r| {
            r.cfg.policies.environments_mut()[0].name = "live".into();
            r.connection("two").policy = Some("live".into());
        },
        &["[policy.prod]", "[policy.prod.startup]", "policy = \"prod\""],
        &["[policy.live]", "[policy.live.startup]", "policy = \"live\""],
    ),
    ("another name for a tunnel", |r| r.cfg.tunnels[0].name = "hop".into(), &["[tunnels.jump]"], &["[tunnels.hop]"]),
    (
        "another name for a preset",
        |r| {
            r.cfg.sessions[0].name = "zone".into();
            let map = &mut r.cfg.policies.environments_mut()[0].policy.session;
            map.set(session::Dbms::Postgres, Some("zone".into()));
        },
        &["postgres = \"utc\"", "[startup.utc]"],
        &["postgres = \"zone\"", "[startup.zone]"],
    ),
    (
        "the last of a table with something unknown",
        |r| {
            let map = &mut r.cfg.policies.environments_mut()[0].policy.session;
            map.set(session::Dbms::Postgres, None);
        },
        &["postgres = \"utc\""],
        &[],
    ),
];

#[test]
fn what_was_not_read_stays_byte_for_byte() {
    for (what, deed, less, more) in DEEDS {
        let (_d, mut r) = newer_rig("in-part");
        let known = keys(&r).len();
        assert_eq!(known, 10, "{:?}", keys(&r));
        deed(&mut r);
        r.save().unwrap_or_else(|e| panic!("{what}: {e:?}"));
        let (gone, new) = lines(&newer(), &text(&r));
        assert_eq!(
            (gone, new),
            (less.iter().map(|s| s.to_string()).collect(), more.iter().map(|s| s.to_string()).collect()),
            "{what}: {}",
            text(&r)
        );
        // It is known still, and a second save changes nothing.
        let left = if what.starts_with("a setting that") { known - 1 } else { known };
        assert_eq!(keys(&r).len(), left, "{what}");
        assert_eq!(in_part(&r.path).cfg.base.unread(), r.cfg.base.unread(), "{what}");
        let once = text(&r);
        r.save().unwrap();
        assert_eq!(text(&r), once, "{what}");
    }
}

#[test]
fn what_was_not_read_goes_by_the_new_names() {
    let (_d, mut r) = newer_rig("in-part-names");
    let effect = |r: &Rig, key: &str| keys(r).into_iter().find(|(k, _)| *k == key).map(|(_, e)| e.clone());
    assert_eq!(effect(&r, "policy.prod.mask"), Some(part::Effect::Environment("prod".into())));
    r.cfg.policies.environments_mut()[0].name = "live".into();
    r.connection("two").policy = Some("live".into());
    r.cfg.tunnels[0].name = "hop".into();
    r.save().unwrap();
    assert_eq!(effect(&r, "policy.live.mask"), Some(part::Effect::Environment("live".into())));
    assert_eq!(effect(&r, "tunnels.hop.certificate"), Some(part::Effect::Tunnel("hop".into())));
    assert_eq!(effect(&r, "policy.prod.mask"), None);
}

#[test]
fn a_deleted_item_takes_only_its_own_along() {
    let (_d, mut r) = newer_rig("in-part-delete");
    r.delete("one");
    r.save().unwrap();
    let (gone, new) = lines(&newer(), &text(&r));
    assert!(new.is_empty(), "{new:?}");
    let rest = |s: &String| !(s.is_empty() || s.starts_with('#'));
    let of_one = ["[[connections]]", "name = \"one\"", "host = \"a\"", "proxy = { kind = \"socks\" } # by hand"];
    let gone: Vec<&String> = gone.iter().filter(|s| rest(s)).collect();
    assert!(of_one.iter().all(|l| gone.iter().any(|g| g == l)) && gone.len() == 8, "{gone:?}");
    assert!(!keys(&r).iter().any(|(k, _)| k.starts_with("connections")), "{:?}", keys(&r));
    assert_eq!(keys(&r).len(), 9);
}

#[test]
fn a_table_that_holds_only_what_is_not_known_takes_a_new_key() {
    let (_d, mut r) = newer_rig("in-part-table");
    let set = |r: &mut Rig, to: Option<String>| {
        r.cfg.policies.environments_mut()[0].policy.session.set(session::Dbms::Postgres, to);
        r.save().unwrap();
    };
    set(&mut r, None);
    set(&mut r, Some("utc".into()));
    let (gone, new) = lines(&newer(), &text(&r));
    assert!(gone.is_empty() && new.is_empty(), "{gone:?} {new:?}");
}

#[test]
fn a_file_that_went_away_is_written_with_what_was_not_read() {
    let (_d, mut r) = newer_rig("in-part-gone");
    std::fs::remove_file(&r.path).unwrap();
    r.cfg.theme = "dracula".into();
    r.save().unwrap();
    assert_eq!(text(&r), newer().replace("\"nord\"", "\"dracula\""));
}

#[test]
fn what_others_write_meanwhile_stays_next_to_what_was_not_read() {
    let (_d, mut r) = newer_rig("in-part-others");
    let theirs = newer().replace("tips = \"off\"\n", "tips = \"off\"\ntaste = \"salt\"\n");
    std::fs::write(&r.path, &theirs).unwrap();
    r.connection("two").host = "b2".into();
    assert!(r.save().unwrap().foreign);
    assert_eq!(text(&r), theirs.replace("host = \"b\"", "host = \"b2\""));
    // The same connection changed there, in what is not known here: theirs stays.
    let theirs = text(&r).replace("socks", "http");
    std::fs::write(&r.path, &theirs).unwrap();
    r.connection("one").host = "a2".into();
    refused(&mut r, changed(ConfigItem::Connection, "one"));
    assert_eq!(text(&r), theirs);
}

#[test]
fn passwords_are_not_moved_out_of_a_file_read_in_part() {
    let d = dir("in-part-migration");
    let path = d.0.join("config.toml");
    let plain = file().replace("host = \"b\"\n", "host = \"b\"\npassword = \"pw\"\n");
    std::fs::write(&path, &plain).unwrap();
    assert!(Rig::open(&path).cfg.needs_migration());
    std::fs::write(&path, plain.replace("[ui]\n", "[holograms]\non = true\n\n[ui]\n")).unwrap();
    assert!(!in_part(&path).cfg.needs_migration());
}

/// The default rules have no table once all of them are the built-in ones again; it stays for what is
/// not known in it, and takes a new rule.
#[test]
fn the_default_rules_keep_what_was_not_read() {
    for (tag, rules, one, bare) in [
        (
            "table",
            "[policy.default]\nread_only = true\nmask = [\"mail\"] # new\n\n[policy.prod]\n",
            "read_only = true\n",
            false,
        ),
        (
            "inline",
            "[policy]\ndefault = { mask = [\"mail\"], read_only = true }\n\n[policy.prod]\n",
            ", read_only = true",
            false,
        ),
        ("bare", "[policy.default]\nmask = [\"mail\"] # new\n\n[policy.prod]\n", "", true),
    ] {
        let d = dir(&format!("in-part-default-{tag}"));
        let path = d.0.join("config.toml");
        let was = file().replace("[policy.prod]\n", rules);
        std::fs::write(&path, &was).unwrap();
        let mut r = in_part(&path);
        let set = |r: &mut Rig, to: bool| {
            let mut p = r.cfg.policies.default_rules().clone();
            p.read_only = to;
            r.cfg.policies.insert(policy::DEFAULT, p);
            r.save().unwrap_or_else(|e| panic!("{tag}: {e:?}"));
            assert_eq!(keys(r), [("policy.default.mask", &part::Effect::All)], "{tag}: {}", text(r));
            assert!(text(r).contains("mask = [\"mail\"]"), "{tag}: {}", text(r));
        };
        if !bare {
            set(&mut r, false);
            assert_eq!(text(&r).replace(' ', ""), was.replace(one, "").replace(' ', ""), "{tag}");
        }
        set(&mut r, true);
        assert!(now_in_part(&r).cfg.policies.default_rules().read_only, "{tag}: {}", text(&r));
        assert!(!bare || lines(&was, &text(&r)).0.is_empty(), "{tag}: {}", text(&r));
    }
}

fn now_in_part(r: &Rig) -> Rig {
    in_part(&r.path)
}

/// Nor does any other table go that has nothing known left.
#[test]
fn a_table_with_nothing_known_left_keeps_what_was_not_read() {
    let (_d, mut r) = newer_rig("in-part-emptied");
    let known = keys(&r).len();
    r.cfg.policies.environments_mut()[0].policy.read_only = false;
    r.cfg.policies.environments_mut()[0].policy.session.set(session::Dbms::Postgres, None);
    r.cfg.prefs.tips = Default::default();
    r.save().unwrap();
    let (gone, new) = lines(&newer(), &text(&r));
    assert_eq!(gone.iter().filter(|l| !l.is_empty()).count(), 3, "{gone:?}");
    assert!(new.iter().all(|l| l.trim().is_empty() || l.starts_with('#')), "{new:?}");
    assert_eq!(keys(&r).len(), known);
}

/// What is in the way of a change here without being known: it is not written over.
#[test]
fn what_was_not_read_is_not_written_over() {
    let d = dir("in-part-over");
    let path = d.0.join("config.toml");
    let open = |text: &str| {
        std::fs::write(&path, text).unwrap();
        in_part(&path)
    };
    // An environment, a tunnel and a preset of which nothing could be read: their names are taken.
    let whole = file()
        .replace("[policy.prod]\n", "[policy]\nlive = \"see elsewhere\"\n\n[policy.prod]\n")
        .replace("[startup.utc]\n", "[startup]\nzone = \"later\"\n\n[startup.utc]\n")
        .replace("[tunnels.jump]\n", "[tunnels]\nhop = \"later\"\n\n[tunnels.jump]\n");
    let taken = |item, name: &str| ConfigConflict::Taken { item, name: name.into() };
    let mut r = open(&whole);
    assert_eq!(keys(&r).len(), 3, "{:?}", keys(&r));
    r.cfg.policies.environments_mut()[0].name = "live".into();
    r.connection("two").policy = Some("live".into());
    refused(&mut r, taken(ConfigItem::Environment, "live"));
    let mut r = open(&whole);
    r.cfg.sessions[0].name = "zone".into();
    refused(&mut r, taken(ConfigItem::Startup, "zone"));
    let mut r = open(&whole);
    r.cfg.tunnels[0].name = "hop".into();
    refused(&mut r, taken(ConfigItem::Tunnel, "hop"));
    assert_eq!(text(&r), whole);
    // Folders in a form that is not known.
    for (folders, with_new) in [
        (
            "folders = [\"a\", { name = \"b\", color = \"red\" }] # mine",
            Some("folders = [\"a\", { name = \"b\", color = \"red\" }, \"new\"] # mine"),
        ),
        ("folders = { a = 1 }", None),
    ] {
        let was = file().replace("theme = \"nord\"", &format!("{folders}\ntheme = \"nord\""));
        let mut r = open(&was);
        r.cfg.folders.insert(&FolderPath::parse("new").unwrap());
        r.connection("one").folder = Some("new".into());
        r.save().unwrap();
        let now = text(&r);
        assert!(now.contains(with_new.unwrap_or(folders)), "{now}");
        assert!(now.contains("folder = \"new\""), "{now}");
        assert_eq!(keys(&r).len(), 1);
    }
    // The connection used last, too.
    let was = file().replace("theme = \"nord\"", "last_used = { id = \"x\" }\ntheme = \"nord\"");
    let mut r = open(&was);
    r.cfg.last_used = id(TWO);
    r.save().unwrap();
    assert_eq!(text(&r), was);
}
