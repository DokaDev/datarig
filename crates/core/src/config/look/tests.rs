use super::*;
use crate::config::part;

const FILE: &str = r#"version = 2
[[connections]]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c01"
name = "shop"
policy = "prod"
tunnel = "hop"
[policy.prod]
confirm = "writes"
[tunnels.hop]
id = "8f0c6d1e-2b4a-4c1e-9a53-0d1f6a7b2c03"
host = "bastion"
user = "me"
auth = "agent"
"#;

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("datarig-look-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
    fn file(&self) -> PathBuf {
        self.0.join("config.toml")
    }
    fn write(&self, text: &str) {
        std::fs::write(self.file(), text).unwrap();
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ask(form: bool) -> Ask {
    let c = part::read(FILE).unwrap().config;
    Ask {
        connection: c.connections[0].clone(),
        policies: c.policies,
        tunnels: c.tunnels,
        sessions: c.sessions,
        lock_wait: None,
        idle_disconnect: None,
        form,
        offer: false,
    }
}

fn known(text: Option<&str>) -> Known {
    let k = Known::default();
    *k.hold() = Arc::new(text.map(str::to_string));
    k
}

fn look(dir: &Dir, was: Option<&str>) -> Answer {
    Reader::new(dir.file(), known(was)).answer(&[&ask(false)]).remove(0).answer
}

#[test]
fn a_file_as_it_was_opens_and_a_stricter_one_does_not() {
    let dir = Dir::new("plain");
    dir.write(FILE);
    assert_eq!(look(&dir, Some(FILE)), Ok(None));
    dir.write(&FILE.replace("confirm", "read_only = true\nconfirm"));
    let c = Change { key: "policy.prod.read_only".into(), line: Some(8) };
    assert_eq!(look(&dir, Some(FILE)), Err(Refused::Changed(c)));
    dir.write(&FILE.replace("\"writes\"", "\"destructive\""));
    let c = Change { key: "policy.prod.confirm".into(), line: Some(8) };
    assert_eq!(look(&dir, Some(FILE)), Ok(Some(c)));
}

#[test]
fn a_file_that_is_not_one_any_more_opens_nothing() {
    let dir = Dir::new("none");
    assert_eq!(look(&dir, None), Ok(None), "never there");
    assert_eq!(look(&dir, Some(FILE)), Err(Refused::Missing));
    dir.write(" \n");
    assert_eq!(look(&dir, Some(FILE)), Err(Refused::Emptied));
    dir.write("version = 2\n[policy.prod\n");
    assert!(matches!(look(&dir, Some(FILE)), Err(Refused::Broken(e)) if matches!(*e, ConfigError::Syntax(_))));
    dir.write("version = 99\n");
    assert!(matches!(look(&dir, Some(FILE)), Err(Refused::Broken(e)) if matches!(*e, ConfigError::Version(99))));
    std::fs::remove_file(dir.file()).unwrap();
    std::fs::create_dir(dir.file()).unwrap();
    assert!(matches!(look(&dir, Some(FILE)), Err(Refused::Unreadable(_))));
}

/// A pipe has no end that would come.
#[cfg(unix)]
#[test]
fn a_pipe_is_not_waited_for() {
    let dir = Dir::new("pipe");
    let made = std::process::Command::new("mkfifo").arg(dir.file()).status().unwrap();
    assert!(made.success());
    assert!(matches!(look(&dir, Some(FILE)), Err(Refused::Unreadable(_))));
}

#[cfg(unix)]
#[test]
fn a_link_is_followed_each_time() {
    let dir = Dir::new("link");
    let (one, two) = (dir.0.join("one"), dir.0.join("two"));
    std::fs::write(&one, FILE).unwrap();
    std::fs::write(&two, FILE.replace("confirm", "read_only = true\nconfirm")).unwrap();
    std::os::unix::fs::symlink(&one, dir.file()).unwrap();
    assert_eq!(look(&dir, Some(FILE)), Ok(None));
    std::fs::remove_file(dir.file()).unwrap();
    std::os::unix::fs::symlink(&two, dir.file()).unwrap();
    assert!(matches!(look(&dir, Some(FILE)), Err(Refused::Changed(_))));
}

/// What the user writes in a form is theirs; what it names is the file's.
#[test]
fn a_form_is_compared_by_what_it_takes_from_the_file() {
    let dir = Dir::new("form");
    let said = |now: &str| {
        dir.write(now);
        let mut a = ask(true);
        a.connection.host = "typed".into();
        a.connection.id = crate::profile::ProfileId::new();
        Reader::new(dir.file(), known(Some(FILE))).answer(&[&a]).remove(0).answer
    };
    assert_eq!(said(&FILE.replace("name = \"shop\"", "name = \"shop\"\nhost = \"other\"")), Ok(None));
    let c = Change { key: "tunnels.hop.host".into(), line: Some(11) };
    assert_eq!(said(&FILE.replace("bastion", "elsewhere")), Err(Refused::Changed(c)));
    let c = Change { key: "policy.prod.read_only".into(), line: Some(8) };
    assert_eq!(said(&FILE.replace("confirm", "read_only = true\nconfirm")), Err(Refused::Changed(c)));
    let c = Change { key: "tunnels.hop.later".into(), line: Some(11) };
    assert_eq!(said(&FILE.replace("host = \"b", "later = 1\nhost = \"b")), Err(Refused::Unknown(c)));
}

/// The app saves while the look has read the old file, or the new one before the app says so.
#[test]
fn the_apps_own_save_is_not_a_change_of_others() {
    let dir = Dir::new("save");
    dir.write(FILE);
    let known = known(Some(FILE));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (k, d, file) = (known.clone(), done.clone(), dir.file());
    let saver = std::thread::spawn(move || {
        for i in 0..300 {
            let text = FILE.replace("confirm", &format!("tx_idle_warning = \"{}s\"\nconfirm", 9000 - i));
            let mut held = k.hold();
            fsutil::change::<_, ()>(&file, true, |_| Ok((Some(text.clone()), ()))).unwrap();
            *held = Arc::new(Some(text));
            drop(held);
            std::thread::sleep(Duration::from_millis(2));
        }
        d.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    let mut reader = Reader::new(dir.file(), known);
    let mut looks = 0;
    while !done.load(std::sync::atomic::Ordering::SeqCst) {
        let a = reader.answer(&[&ask(false)]).remove(0).answer;
        assert!(a.is_ok(), "{a:?}");
        looks += 1;
    }
    saver.join().unwrap();
    assert!(looks > 20, "{looks}");
}

#[tokio::test]
async fn one_look_answers_and_one_without_an_answer_is_waited_for_once() {
    let dir = Dir::new("thread");
    dir.write(FILE);
    let known = known(Some(FILE));
    let looker = Looker::start(dir.file(), known.clone()).unwrap();
    assert_eq!(looker.look(ask(false)).await.answer, Ok(None));
    // The reader waits for the app as for a disk that does not answer.
    let limit = Duration::from_millis(50);
    let held = known.0.clone();
    let held = std::thread::spawn({
        let (tx, rx) = mpsc::channel::<()>();
        let stop = tx;
        let (started, wait) = mpsc::channel();
        std::thread::spawn(move || {
            let _held = held.lock().unwrap();
            started.send(()).unwrap();
            let _ = rx.recv();
        });
        wait.recv().unwrap();
        move || stop
    })
    .join()
    .unwrap();
    assert_eq!(looker.look_for(ask(false), limit).await, Err(Refused::NoAnswer));
    let start = Instant::now();
    assert_eq!(looker.look(ask(false)).await.answer, Err(Refused::NoAnswer));
    assert!(start.elapsed() < Duration::from_secs(1), "nobody waits again");
    drop(held);
    // It answers again: the next one is told.
    let until = Instant::now() + Duration::from_secs(5);
    while looker.look(ask(false)).await.answer.is_err() {
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}
