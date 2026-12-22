//! A file through the whole app into a real table and out again (#362): the import's dialog, driven
//! with its keys, then the explorer's export of the table, which writes the very bytes of the file.

use super::run::Imports;
use datarig_core::config::Config;
use datarig_core::export::tables::Kind;
use datarig_core::import::CHOICES;
use datarig_core::secret::{MemoryStore, SecretStore};
use datarig_i18n::Lang;
use datarig_tui::app::export::{ExportFormat, TablesRequest, TablesTarget};
use datarig_tui::app::import::{Report, Step};
use datarig_tui::app::{App, AppEvent, Startup};
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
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
    app: App,
    rx: UnboundedReceiver<AppEvent>,
}

impl Driven {
    fn key(&mut self, code: KeyCode) {
        self.app.handle_event(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    async fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        while !done(&self.app) {
            let ev = tokio::time::timeout(Duration::from_secs(60), self.rx.recv()).await;
            let ev = ev.unwrap_or_else(|_| panic!("waited for {what}: {:?} {:?}", self.app.status, self.app.notices));
            self.app.on_app_event(ev.expect("the app's events"));
        }
    }
}

/// `text`: a type of text of 60 characters of any script; `number`: one that keeps two digits after
/// the point as they are written. The table is the caller's to drop.
pub async fn a_file_comes_back(im: &Imports<'_>, name: &str, text: &str, number: &str) {
    comes_back(im, name, (text, number), None).await;
    // In an encoding from before Unicode, chosen in the dialog: the same text is in the table.
    comes_back(im, &format!("{name}k"), (text, number), Some("cp949")).await;
}

async fn comes_back(im: &Imports<'_>, name: &str, (text, number): (&str, &str), charset: Option<&str>) {
    let t = im.named(name);
    im.sql(&format!("CREATE TABLE {t} (n int NOT NULL PRIMARY KEY, v {text}, d {number})")).await;
    let dir = std::env::temp_dir().join(format!("datarig-import-round-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (from, to) = (dir.join("in.csv"), dir.join("out.csv"));
    let sent = file(if charset.is_some() { "\u{ba39}\u{b290}\u{b77c} \u{b620}\u{bc29}" } else { "caf\u{e9}" });
    let (korean, _, lost) = CHOICES[0].0.encode(&sent);
    assert!(charset.is_none() || (!lost && std::str::from_utf8(&korean).is_err()));
    std::fs::write(&from, if charset.is_some() { &korean[..] } else { sent.as_bytes() }).unwrap();

    let cfg = Config { connections: vec![im.server.cfg.clone()], ..Config::default() };
    let mut app = App::new(&cfg, None, Lang::En);
    app.set_secret_store(Arc::new(MemoryStore::new()) as Arc<dyn SecretStore>);
    let (tx, rx) = unbounded_channel();
    app.start(tx, Startup::Normal);
    let mut d = Driven { app, rx };
    let id = d.app.profiles[0].id;
    d.key(KeyCode::Enter);
    d.until("the connection", |a| a.conns.is_connected(id)).await;

    d.app.open_import(id, None, im.table(name));
    from.to_str().unwrap().chars().for_each(|c| d.key(KeyCode::Char(c)));
    if let Some(charset) = charset {
        d.key(KeyCode::Down);
        d.key(KeyCode::Enter);
        charset.chars().for_each(|c| d.key(KeyCode::Char(c)));
        d.key(KeyCode::Enter);
        d.key(KeyCode::Up);
    }
    d.key(KeyCode::Enter);
    d.until("the columns", |a| a.import().is_some_and(|i| i.step == Step::Columns)).await;
    d.key(KeyCode::Enter);
    let checked = |a: &App| a.import().and_then(|i| i.checked()).map(|c| c.found.problems.clone());
    d.until("the check", |a| checked(a).is_some()).await;
    assert_eq!(checked(&d.app), Some(Vec::new()));
    d.key(KeyCode::Char('y'));
    d.until("the end", |a| a.import().is_some_and(|i| i.ended.is_some())).await;
    let report = &d.app.import().unwrap().ended.as_ref().unwrap().report;
    match report {
        Report::Done { rows } => assert_eq!(*rows, ROWS as u64),
        Report::Stopped { .. } | Report::NoAnswer => panic!("stopped"),
        Report::Failed { failure, .. } => panic!("{failure:?}"),
    }
    assert_eq!(im.rows_in(name).await, ROWS as u64, "rows another session counts");
    d.key(KeyCode::Enter);

    let req = TablesRequest {
        profile: id,
        database: None,
        schema: im.server.schema.into(),
        tables: vec![(name.into(), Kind::Table)],
        format: ExportFormat::Csv,
        csv: Default::default(),
        target: TablesTarget::File(to.clone()),
        replace: Default::default(),
        confirmed: true,
    };
    d.app.start_tables_export(req).expect("the export starts");
    d.until("the export", |a| a.tables_export().is_some_and(|j| j.ended.is_some())).await;
    let back = std::fs::read_to_string(&to).unwrap();
    let other = sent.lines().zip(back.lines()).position(|(a, b)| a != b);
    let line = other.map(|k| (sent.lines().nth(k), back.lines().nth(k)));
    assert!(sent == back, "{name}: {} and {} bytes, first other line {other:?}: {line:?}", sent.len(), back.len());
    let _ = std::fs::remove_dir_all(&dir);
}
