//! A file through the whole app into a real table and out again (#362): the import's dialog, driven
//! with its keys, then the explorer's export of the table, which writes the very bytes of the file.

use super::run::Imports;
use datarig_core::config::Config;
use datarig_core::export::tables::Kind;
use datarig_core::import::{CHOICES, Problem};
use datarig_core::profile::ConnectionConfig;
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_i18n::Lang;
use datarig_tui::app::export::{ExportFormat, TablesRequest, TablesTarget};
use datarig_tui::app::import::{Report, Step};
use datarig_tui::app::{App, AppEvent, Startup};
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const ROWS: usize = 2_500;

/// A file as the app's export writes one: NULL and empty text, quotes, delimiters and line breaks in
/// a value, `other` scripts, numbers with the digits the column keeps.
fn file(other: &str) -> String {
    let mut out = String::from("n,v,d\n");
    for n in 1..=ROWS {
        let v = match n % 7 {
            0 => String::new(),
            1 => "\"\"".into(),
            2 => format!("\"a, \"\"quoted\"\" {n}\""),
            3 => format!("\"two\nlines {n}\""),
            4 => format!("{other} \u{65e5}\u{672c} {n}"),
            5 => format!("  spaces {n}"),
            _ => format!("O'Brien \\ {n}"),
        };
        let d = if n % 5 == 0 { String::new() } else { format!("{n}.{:02}", n % 100) };
        out += &format!("{n},{v},{d}\n");
    }
    out
}

struct Driven {
    app: Box<App>,
    rx: UnboundedReceiver<AppEvent>,
}

impl Driven {
    fn key(&mut self, code: KeyCode) {
        self.app.handle_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    /// The app, connected to the server.
    async fn open(im: &Imports<'_>) -> Self {
        let session_sql = im.startup.iter().map(|s| s.sql.clone()).collect();
        let connection = ConnectionConfig { session_sql, ..im.server.cfg.clone() };
        let cfg = Config { connections: vec![connection], ..Config::default() };
        let mut app = Box::new(App::new(&cfg, None, Lang::En));
        app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
        let (tx, rx) = unbounded_channel();
        app.start(tx, Startup::Normal);
        let mut d = Driven { app, rx };
        let id = d.app.profiles[0].id;
        d.key(KeyCode::Enter);
        d.until("the connection", |a| a.conns.is_connected(id)).await;
        d
    }

    /// What the check finds in the file `from` for table `name`.
    async fn check(&mut self, im: &Imports<'_>, name: &str, from: &Path) -> Vec<Problem> {
        self.app.open_import(self.app.profiles[0].id, None, im.table(name));
        from.to_str().unwrap().chars().for_each(|c| self.key(KeyCode::Char(c)));
        self.key(KeyCode::Enter);
        self.until("the columns", |a| a.import().is_some_and(|i| i.step == Step::Columns)).await;
        self.key(KeyCode::Enter);
        let checked = |a: &App| a.import().and_then(|i| i.checked()).map(|c| c.found.problems.clone());
        self.until("the check", |a| checked(a).is_some()).await;
        checked(&self.app).unwrap()
    }

    /// The file `from`, of `rows` rows that all fit, into table `name` by the dialog's keys.
    async fn import(&mut self, im: &Imports<'_>, name: &str, from: &Path, charset: Option<&str>, rows: u64) {
        self.app.open_import(self.app.profiles[0].id, None, im.table(name));
        from.to_str().unwrap().chars().for_each(|c| self.key(KeyCode::Char(c)));
        if let Some(charset) = charset {
            // Past the format.
            self.key(KeyCode::Down);
            self.key(KeyCode::Down);
            self.key(KeyCode::Enter);
            charset.chars().for_each(|c| self.key(KeyCode::Char(c)));
            self.key(KeyCode::Enter);
            self.key(KeyCode::Up);
            self.key(KeyCode::Up);
        }
        self.key(KeyCode::Enter);
        self.until("the columns", |a| a.import().is_some_and(|i| i.step == Step::Columns)).await;
        self.key(KeyCode::Enter);
        let checked = |a: &App| a.import().and_then(|i| i.checked()).map(|c| c.found.problems.clone());
        self.until("the check", |a| checked(a).is_some()).await;
        assert_eq!(checked(&self.app), Some(Vec::new()));
        self.key(KeyCode::Char('y'));
        self.until("the end", |a| a.import().is_some_and(|i| i.ended.is_some())).await;
        let report = &self.app.import().unwrap().ended.as_ref().unwrap().report;
        match report {
            Report::Done { rows: sent } => assert_eq!(*sent, rows),
            Report::Stopped { .. } | Report::NoAnswer => panic!("stopped"),
            Report::Failed { failure, .. } => panic!("{failure:?}"),
        }
        assert_eq!(im.rows_in(name).await, rows, "rows another session counts");
        self.key(KeyCode::Enter);
    }

    /// Table `name` into the file `to`, by the explorer's export.
    async fn export(&mut self, im: &Imports<'_>, name: &str, to: &Path, json: bool) {
        let req = TablesRequest {
            profile: self.app.profiles[0].id,
            database: None,
            schema: im.server.schema.into(),
            tables: vec![(name.into(), Kind::Table)],
            format: if json { ExportFormat::JsonLines } else { ExportFormat::Csv },
            csv: Default::default(),
            target: TablesTarget::File(to.into()),
            replace: Default::default(),
            confirmed: true,
        };
        self.app.start_tables_export(req).expect("the export starts");
        self.until("the export", |a| a.tables_export().is_some_and(|j| j.ended.is_some())).await;
    }

    async fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        while !done(&self.app) {
            let ev = tokio::time::timeout(Duration::from_secs(60), self.rx.recv()).await;
            let ev = ev.unwrap_or_else(|_| panic!("waited for {what}: {:?} {:?}", self.app.status, self.app.notices));
            self.app.on_app_event(ev.expect("the app's events"));
        }
    }
}

/// What the dialog's check finds in a file of `text` for table `name`.
pub async fn problems(im: &Imports<'_>, name: &str, text: &str) -> Vec<Problem> {
    let from = std::env::temp_dir().join(format!("datarig-it-{}-{name}.csv", im.server.schema));
    std::fs::write(&from, text).unwrap();
    let found = Driven::open(im).await.check(im, name, &from).await;
    std::fs::remove_file(&from).unwrap();
    found
}

/// What the dialog says when an import into table `name` is prepared while another session holds the table
/// by `hold`, for `held`; `None` when it goes on to the columns.
pub async fn refused_behind(im: &Imports<'_>, name: &str, hold: &[String], held: Duration) -> Option<String> {
    let from = std::env::temp_dir().join(format!("datarig-it-{}-{name}.csv", im.server.schema));
    std::fs::write(&from, "n,v\n1,a\n").unwrap();
    let mut d = Driven::open(im).await;
    // Held before the dialog opens, which reads the table at once.
    let mut other = im.session().await;
    for sql in hold {
        other.must(sql).await;
    }
    d.app.open_import(d.app.profiles[0].id, None, im.table(name));
    from.to_str().unwrap().chars().for_each(|c| d.key(KeyCode::Char(c)));
    let let_go = async move {
        tokio::time::sleep(held).await;
        other.must("ROLLBACK").await;
    };
    d.key(KeyCode::Enter);
    let said = |a: &App| match a.import() {
        Some(i) if i.step == Step::Columns => Some(None),
        Some(i) => i.refused().map(|n| Some(n.render(&a.i18n).to_string())),
        None => None,
    };
    let prepared = async {
        d.until("the table", |a| said(a).is_some()).await;
        said(&d.app).unwrap()
    };
    let (found, ()) = tokio::join!(prepared, let_go);
    std::fs::remove_file(&from).unwrap();
    found
}

/// `text`: a type of text of 60 characters of any script; `number`: one that keeps two digits after
/// the point as they are written. The table is the caller's to drop.
pub async fn a_file_comes_back(im: &Imports<'_>, name: &str, text: &str, number: &str) {
    comes_back(im, name, (text, number), None).await;
    // In an encoding from before Unicode, chosen in the dialog: the same text is in the table.
    comes_back(im, &format!("{name}k"), (text, number), Some("cp949")).await;
}

/// [`a_file_comes_back`] for JSON Lines.
pub async fn a_json_file_comes_back(im: &Imports<'_>, name: &str, text: &str, number: &str) {
    comes_back(im, name, (text, number), Some("json")).await;
}

/// The rows of [`file`] as an export writes them as JSON Lines.
fn json_file(other: &str) -> String {
    let row = |n: usize| {
        let v = match n % 7 {
            0 => "null".into(),
            1 => "\"\"".into(),
            2 => format!("\"a, \\\"quoted\\\" {n}\""),
            3 => format!("\"two\\nlines {n}\""),
            4 => format!("\"{other} \u{65e5}\u{672c} {n}\""),
            5 => format!("\"  spaces {n}\""),
            _ => format!("\"O'Brien \\\\ {n}\""),
        };
        let d = if n.is_multiple_of(5) { "null".into() } else { format!("{n}.{:02}", n % 100) };
        format!("{{\"n\":{n},\"v\":{v},\"d\":{d}}}\n")
    };
    (1..=ROWS).map(row).collect()
}

/// `kind`: an encoding the file is in, or `json`.
async fn comes_back(im: &Imports<'_>, name: &str, (text, number): (&str, &str), kind: Option<&str>) {
    let json = kind == Some("json");
    let charset = kind.filter(|_| !json);
    let t = im.named(name);
    im.sql(&format!("CREATE TABLE {t} (n int NOT NULL PRIMARY KEY, v {text}, d {number})")).await;
    let dir = std::env::temp_dir().join(format!("datarig-import-round-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let end = if json { "jsonl" } else { "csv" };
    let (from, to) = (dir.join(format!("in.{end}")), dir.join(format!("out.{end}")));
    let sent = if json { json_file } else { file }(if charset.is_some() {
        "\u{ba39}\u{b290}\u{b77c} \u{b620}\u{bc29}"
    } else {
        "caf\u{e9}"
    });
    let (korean, _, lost) = CHOICES[0].0.encode(&sent);
    assert!(charset.is_none() || (!lost && std::str::from_utf8(&korean).is_err()));
    std::fs::write(&from, if charset.is_some() { &korean[..] } else { sent.as_bytes() }).unwrap();

    // On the heap: the app's futures, one in another, are large for a test's stack.
    let mut d = Box::pin(Driven::open(im)).await;
    Box::pin(d.import(im, name, &from, charset, ROWS as u64)).await;
    Box::pin(d.export(im, name, &to, json)).await;
    let back = std::fs::read_to_string(&to).unwrap();
    same_lines(name, &sent, &back);
    let _ = std::fs::remove_dir_all(&dir);
}

fn same_lines(name: &str, sent: &str, back: &str) {
    let other = sent.lines().zip(back.lines()).position(|(a, b)| a != b);
    let line = other.map(|k| (sent.lines().nth(k), back.lines().nth(k)));
    assert!(sent == back, "{name}: {} and {} bytes, first other line {other:?}: {line:?}", sent.len(), back.len());
}

/// The `rows` rows of table `from`, exported from the explorer as JSON Lines into `dir`, go into the empty
/// table `to` of the same columns, whose export is then the same file.
pub async fn a_table_goes_into_another(im: &Imports<'_>, dir: &Path, (from, to): (&str, &str), rows: u64) {
    let mut d = Driven::open(im).await;
    let (first, second) = (dir.join(format!("{from}.jsonl")), dir.join(format!("{to}.jsonl")));
    d.export(im, from, &first, true).await;
    d.import(im, to, &first, None, rows).await;
    d.export(im, to, &second, true).await;
    same_lines(to, &std::fs::read_to_string(&first).unwrap(), &std::fs::read_to_string(&second).unwrap());
}
