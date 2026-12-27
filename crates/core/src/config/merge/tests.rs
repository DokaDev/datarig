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
        let saved = c.base.save(&self.path, settings, profiles)?;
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
