//! Paging through the real `App` event path with a fake clock (policy `paging` and
//! `paging_idle_timeout`, explicit pages). A result the driver did not hold (`Released` before
//! its first page, the default `paging = "no_hold"`) pages only by running its SELECT again; the
//! other tests answer as a driver holding the portal does. The grid shows one page at a time:
//! `n`/`p` (and the title's `‹`/`›`) move between pages, pages already fetched come from the
//! result's rows without a command, the page past them is fetched while the portal is open.
//! The results title says where the pages are on its right, in parentheses. A portal outside
//! the user's transaction closes after the policy's timeout without a fetch; one inside it never
//! does. Past a closed portal the next page runs the statement again only when it is a plain
//! `SELECT` (announced), anything else is refused. Counting runs only when the user asks. No
//! real sleeps.

use crate::common;

use common::*;
use datarig_core::driver::PagingMode;
use datarig_core::driver::{DbCommand, DbError, DbEvent, Outcome};
use datarig_core::policy::Policy;
use datarig_i18n::Lang;
use datarig_tui::app::{Paging, Results};
use datarig_tui::widgets::editor::Editor;
use ratatui::crossterm::event::{KeyCode, MouseButton, MouseEventKind};
use std::time::Duration;

const SEC: Duration = Duration::from_secs(1);

fn page(from: usize, n: usize) -> Vec<Vec<Option<String>>> {
    (from..from + n).map(|i| vec![Some(i.to_string())]).collect()
}

/// Run the statement under the cursor in the active tab and answer with a first page of `n`
/// rows (`more`: the portal stays open). Returns the statement id.
fn first_page(h: &mut Harness, n: usize, more: bool) -> u64 {
    h.ctrl('e');
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    h.tab_db(index, DbEvent::TxOpen(true));
    let columns = Some(vec![meta("id", "int8", true, false)]);
    h.tab_db(index, DbEvent::Page { id, columns, rows: page(0, n), more, elapsed: Duration::from_millis(2) });
    id
}

/// The results panel's top border as drawn at `w`×`hh` (its title and paging state).
fn results_title(h: &mut Harness, w: u16, hh: u16) -> String {
    let t = h.draw(w, hh);
    row_text(t.backend().buffer(), h.app.layout.results.y)
}

/// A table tab's query bar (the rows of the result shown are said there).
fn bar_line(h: &mut Harness, w: u16, hh: u16) -> String {
    let t = h.draw(w, hh);
    row_text(t.backend().buffer(), h.app.layout.results.y + 1)
}

fn close_requests(cmds: &[DbCommand]) -> Vec<u64> {
    cmds.iter()
        .filter_map(|c| match c {
            DbCommand::ClosePortal { id } => Some(*id),
            _ => None,
        })
        .collect()
}

fn fetches(cmds: &[DbCommand]) -> usize {
    cmds.iter().filter(|c| matches!(c, DbCommand::FetchMore { .. })).count()
}

fn resumes(cmds: &[DbCommand]) -> Vec<(u64, String, u64)> {
    cmds.iter()
        .filter_map(|c| match c {
            DbCommand::Resume { max_rows: None, id, sql, skip, paging: PagingMode::NoHold } => {
                Some((*id, sql.clone(), *skip))
            }
            _ => None,
        })
        .collect()
}

fn counts(cmds: &[DbCommand]) -> Vec<(u64, String)> {
    cmds.iter()
        .filter_map(|c| match c {
            DbCommand::Count { id, sql, .. } => Some((*id, sql.clone())),
            _ => None,
        })
        .collect()
}

/// The first cell of the first row the grid shows.
fn first_shown(h: &Harness) -> Option<String> {
    let t = h.app.tab();
    let Results::Rows(rs) = &t.results else { return None };
    let start = t.grid.window(rs.rows.len()).start;
    match rs.cell(start, 0) {
        datarig_tui::widgets::grid::CellRef::Here(c) => c.clone(),
        _ => None,
    }
}

/// A run and a fetch start by the app's clock, the one their spinners and elapsed time are read by.
#[test]
fn a_run_and_a_fetch_start_by_the_apps_clock() {
    let mut h = Harness::connected(Lang::En);
    h.advance(SEC);
    h.ctrl('e');
    assert_eq!(h.app.tab().exec.running.expect("a run").started, h.clock.now());
    let id = h.app.tab().exec.query_id;
    let columns = Some(vec![meta("id", "int8", true, false)]);
    h.tab_db(0, DbEvent::TxOpen(true));
    h.tab_db(0, DbEvent::Page { id, columns, rows: page(0, 500), more: true, elapsed: SEC / 100 });
    h.advance(SEC);
    h.key(KeyCode::Tab); // results
    h.keys("n");
    assert_eq!(fetches(&h.sent()), 1);
    assert_eq!(h.app.tab().exec.running.expect("a fetch").started, h.clock.now());
}

#[test]
fn an_idle_portal_closes_and_the_next_page_runs_a_select_again() {
    let mut h = Harness::connected(Lang::En);
    // The whole width for the grid and its footer.
    h.app.detail.visible = false;
    let id = first_page(&mut h, 500, true);
    h.sent();
    assert!(h.app.needs_tick(), "the countdown needs the tick");
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("Results · rows 1–500") && title.contains("‹ (page 1 / ? · # count · 30s) › ╮"), "{title}");
    assert!(!h.status(160, 45).contains("paging"), "no countdown in the status bar");
    h.advance(Duration::from_millis(6_500));
    assert!(results_title(&mut h, 160, 45).contains("(page 1 / ? · # count · 24s)"));

    // Scrolling to the end of the page fetches nothing; it says which key shows the next.
    h.key(KeyCode::Tab); // results
    h.keys("G");
    assert_eq!(fetches(&h.sent()), 0, "no infinite scroll");
    assert_eq!(h.app.tab().grid.row, 499);
    h.keys("j");
    assert!(h.status(160, 45).contains("End of the page: n shows the next one"));
    // `n` fetches the next page; it shows once it arrives.
    h.keys("n");
    assert_eq!(fetches(&h.sent()), 1);
    h.advance(40 * SEC);
    assert!(close_requests(&h.sent()).is_empty(), "nothing closes while a fetch runs");
    h.tab_db(0, DbEvent::Page { id, columns: None, rows: page(500, 500), more: true, elapsed: SEC / 100 });
    assert_eq!(first_shown(&h).as_deref(), Some("500"), "the new page is shown");
    h.advance(29 * SEC);
    assert!(close_requests(&h.sent()).is_empty(), "the new page restarted the count");
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("Results · rows 501–1,000") && title.contains("(page 2 / ? · # count · 1s)"), "{title}");

    // 30s without a fetch: the app asks the driver to close the portal, once.
    h.advance(SEC);
    assert_eq!(close_requests(&h.sent()), [id]);
    assert_eq!(h.app.tab().exec.paging, Paging::ClosedIdle);
    h.advance(60 * SEC);
    assert!(h.sent().is_empty(), "asked once");
    let screen = h.screen(160, 45);
    assert!(
        screen.contains("Showing 1,000 rows · paging closed: n runs the SELECT again for the next page"),
        "{screen}"
    );
    assert!(results_title(&mut h, 160, 45).contains("(page 2 / ? · # count · paging closed) › ╮"));
    // Unknown is not absent: the server may have more rows.
    assert!(matches!(&h.app.tab().results, Results::Rows(rs) if rs.more));
    // Autocommit: the driver ended the implicit transaction.
    h.tab_db(0, DbEvent::TxOpen(false));
    assert!(!h.status(160, 45).contains("TX open"));
    // (The page-end hint flashed above, on the real clock.)
    h.app.transient = None;
    assert!(!h.app.needs_tick());

    // Pages already fetched come back without a command.
    h.keys("[");
    assert_eq!(first_shown(&h).as_deref(), Some("0"));
    h.keys("[");
    assert!(h.status(160, 45).contains("First page"));
    h.keys("n");
    assert_eq!(first_shown(&h).as_deref(), Some("500"));
    assert!(h.sent().is_empty(), "served from the fetched rows");

    // Past them: the SELECT runs again, skipping the rows the result has, and it says so.
    h.keys("n");
    let sent = h.sent();
    let [(rid, sql, skip)] = &resumes(&sent)[..] else { panic!("{sent:?}") };
    assert_eq!((sql.as_str(), *skip), ("SELECT * FROM shop.users WHERE id <= 8", 1000));
    assert_ne!(*rid, id);
    // Said in the tab's status (the status bar shows the fetch while it runs).
    let status = h.app.tab().status.as_ref().map(|n| n.render(&h.app.i18n).to_string()).unwrap_or_default();
    assert!(
        status.contains("Paging had closed: ran the SELECT again to fetch rows 1,001–1,500; without ORDER BY"),
        "{status}"
    );
    assert!(
        h.app
            .tab()
            .exec
            .run
            .notes
            .iter()
            .any(|n| matches!(n.msg, datarig_i18n::Msg::ResultsPageResumedUnordered { .. }))
    );
    let columns = Some(vec![meta("id", "int8", true, false)]);
    h.tab_db(0, DbEvent::Page { id: *rid, columns, rows: page(1000, 120), more: false, elapsed: SEC / 100 });
    assert_eq!(first_shown(&h).as_deref(), Some("1000"));
    assert!(matches!(&h.app.tab().results, Results::Rows(rs) if rs.rows.len() == 1120 && !rs.more));
    // The announcement stays in the status bar with the rows it brought.
    h.app.transient = None;
    assert!(h.status(220, 45).contains("Paging had closed: ran the SELECT again"), "{}", h.status(220, 45));
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("Results · rows 1,001–1,120") && title.contains("(page 3 / 3) ›"), "{title}");
    h.keys("n");
    assert!(h.status(160, 45).contains("Last page"));
    assert!(h.sent().is_empty());

    // Running again gives a fresh result with its own countdown.
    h.key(KeyCode::Tab); // explorer
    h.key(KeyCode::Tab); // editor
    let id2 = first_page(&mut h, 500, true);
    assert_ne!(id2, id);
    assert!(matches!(h.app.tab().exec.paging, Paging::Open { .. }));
    assert!(!h.screen(160, 45).contains("paging closed"));
    assert!(results_title(&mut h, 160, 45).contains("(page 1 / ? · # count · 30s)"));
}

/// A portal read inside the user's own transaction is never closed for being
/// idle (the owner reads uncommitted changes there); the transaction indicator stays and
/// quitting still asks.
#[test]
fn inside_the_users_transaction_the_portal_stays_open() {
    let mut h = Harness::connected(Lang::En);
    h.tab_db(0, DbEvent::Block(true));
    first_page(&mut h, 500, true);
    h.sent();
    assert!(matches!(h.app.tab().exec.paging, Paging::Open { in_block: true, .. }));
    assert!(results_title(&mut h, 160, 45).contains("(page 1 / ? · # count · in tx) ›"));
    // No countdown: the only timer is the open transaction's time in the status bar, once a
    // second.
    let now = h.clock.now();
    assert_eq!(h.app.next_tick(now), Some(now + SEC), "no portal timer, the transaction's second");
    h.advance(3600 * SEC);
    assert!(close_requests(&h.sent()).is_empty(), "never closed for being idle");
    // It still pages.
    h.key(KeyCode::Tab);
    h.keys("n");
    assert_eq!(fetches(&h.sent()), 1);
    let id = h.app.tab().exec.query_id;
    h.tab_db(0, DbEvent::Page { id, columns: None, rows: page(500, 500), more: true, elapsed: SEC });
    assert!(matches!(h.app.tab().exec.paging, Paging::Open { in_block: true, .. }), "still in the transaction");
    assert!(h.app.tab().exec.tx_open);
    assert!(h.status(160, 45).contains("TX open"));
    h.ctrl('q');
    assert!(h.screen(160, 45).contains("A transaction is open"), "quitting still asks");
}

#[test]
fn a_result_that_fits_in_one_page_never_counts_down() {
    let mut h = Harness::connected(Lang::En);
    first_page(&mut h, 8, false);
    h.tab_db(0, DbEvent::TxOpen(false));
    h.sent();
    assert_eq!(h.app.tab().exec.paging, Paging::None);
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("Results · 8 rows") && !title.contains("page") && !title.contains('‹'), "{title}");
    h.advance(3600 * SEC);
    assert!(close_requests(&h.sent()).is_empty());
}

#[test]
fn background_tabs_close_too_and_off_disables_it() {
    let mut h = Harness::connected(Lang::En);
    first_page(&mut h, 500, true);
    h.ctrl('t');
    h.sent();
    h.advance(30 * SEC);
    assert_eq!(close_requests(&h.sent()).len(), 1, "the first tab's portal, while another tab is active");

    // A policy with `paging_idle_timeout = "off"`.
    let mut cfg = test_db_config();
    cfg.connections[0].policy = Some("local".into());
    cfg.policies.insert("local", Policy { paging_idle_timeout: None, ..Policy::default() });
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    first_page(&mut h, 500, true);
    h.sent();
    let title = results_title(&mut h, 160, 45);
    assert!(
        title.contains("(page 1 / ? · # count · paging) › ╮") && !title.contains("s)"),
        "open, no countdown: {title}"
    );
    h.advance(3600 * SEC);
    assert!(close_requests(&h.sent()).is_empty());
    assert!(matches!(h.app.tab().exec.paging, Paging::Open { .. }));
}

#[test]
fn a_short_policy_timeout_and_korean_title() {
    let mut cfg = test_db_config();
    cfg.connections[0].policy = Some("careful".into());
    cfg.policies.insert("careful", Policy { paging_idle_timeout: Some(10 * SEC), ..Policy::default() });
    let mut h = Harness::with_config(&cfg, Lang::Ko);
    h.db(DbEvent::Connected);
    first_page(&mut h, 500, true);
    h.sent();
    let title = results_title(&mut h, 160, 45);
    let ko = datarig_i18n::I18n::new(Lang::Ko);
    use datarig_i18n::Msg;
    let rows = ko.msg(&Msg::PaneResultsRange { from: "1".into(), to: "500".into() }).to_string();
    let page = ko.msg(&Msg::ResultsTitlePageCount { page: "1".into(), key: "#".into() }).to_string();
    assert!(title.contains(&rows) && title.contains(&format!("({page} · 10s)")), "{title}");
    h.advance(10 * SEC);
    assert_eq!(close_requests(&h.sent()).len(), 1);
    let screen = h.screen(160, 45);
    let footer = ko.msg(&Msg::ResultsPagingClosedRerun { count: 500, key: "n".into() }).to_string();
    assert!(screen.contains(&footer), "{screen}");
}

/// At 80 columns the title keeps the paging state on its right (the short form); the line
/// stays whole (no wide character is split).
#[test]
fn a_narrow_title_keeps_the_paging_state() {
    for (lang, state) in [(Lang::En, "rows 1–500 ─ (30s) ╮"), (Lang::Ko, "1–500행 ─ (1/? · 30s) ╮")] {
        let mut h = Harness::connected(lang);
        first_page(&mut h, 500, true);
        let title = results_title(&mut h, 80, 24);
        assert!(title.contains(state), "{title}");
        assert_eq!(datarig_tui::text::width(&title), 80, "{title}");
    }
}

/// At narrow widths the title shows the full row range
#[test]
fn a_narrow_title_shows_its_full_row_range() {
    for (lang, state) in [(Lang::En, "rows 1–500"), (Lang::Ko, "1–500행")] {
        let mut h = Harness::connected(lang);
        h.app.detail.visible = false;

        let id = first_page_released(&mut h, 500);

        h.key(KeyCode::Tab);
        h.keys("#");
        h.tab_db(0, DbEvent::Counted { id, result: Ok(1_000_000), snapshot: false });

        let title = results_title(&mut h, 80, 24);

        assert!(title.contains(state), "{title}");
        assert_eq!(datarig_tui::text::width(&title), 80, "{title}");
    }

    for (lang, state) in [(Lang::En, "rows 1,001–1,500"), (Lang::Ko, "1,001–1,500행")] {
        let mut h = Harness::connected(lang);

        let id = first_page(&mut h, 500, true);

        h.key(KeyCode::Tab);
        h.keys("n");
        h.tab_db(0, DbEvent::Page { id, columns: None, rows: page(500, 500), more: true, elapsed: SEC / 100 });
        h.keys("n");
        h.tab_db(0, DbEvent::Page { id, columns: None, rows: page(1000, 500), more: true, elapsed: SEC / 100 });

        assert_eq!(first_shown(&h).as_deref(), Some("1000"));

        let title = results_title(&mut h, 100, 24);

        assert!(title.contains(state), "{title}");
        assert_eq!(datarig_tui::text::width(&title), 100, "{title}");
    }

    // Full range shown on second page in korean
    let mut h = Harness::connected(Lang::Ko);

    let id = first_page(&mut h, 500, true);

    h.key(KeyCode::Tab);
    h.keys("n");

    h.tab_db(0, DbEvent::Page { id, columns: None, rows: page(500, 500), more: true, elapsed: SEC / 100 });

    assert_eq!(first_shown(&h).as_deref(), Some("500"));

    let title = results_title(&mut h, 80, 24);

    assert!(title.contains("501–1,000행"), "{title}");
    assert!(title.contains("(30s)"), "{title}");
    assert_eq!(datarig_tui::text::width(&title), 80, "{title}");

    // Full range shown with an open transaction in korean
    let mut h = Harness::connected(Lang::Ko);
    h.tab_db(0, DbEvent::Block(true));
    first_page(&mut h, 500, true);

    let title = results_title(&mut h, 80, 24);

    assert!(title.contains("1–500행"), "{title}");
    assert_eq!(datarig_tui::text::width(&title), 80, "{title}");
}

/// The title is clipped when the full row range cannot fit
/// beside even the shortest status
#[test]
fn title_is_clipped_when_full_row_range_cannot_fit() {
    let mut h = Harness::connected(Lang::En);

    let id = first_page(&mut h, 500, true);

    h.key(KeyCode::Tab);
    h.keys("n");

    h.tab_db(0, DbEvent::Page { id, columns: None, rows: page(500, 500), more: true, elapsed: SEC / 100 });

    assert_eq!(first_shown(&h).as_deref(), Some("500"));

    let title = results_title(&mut h, 80, 24);

    assert!(!title.contains("501–1,000"), "{title}");
    assert!(title.contains("30s"), "{title}");
    assert_eq!(datarig_tui::text::width(&title), 80, "{title}");
}

/// The title's `‹` and `›` are the previous and next page for the mouse.
#[test]
fn the_title_arrows_page_with_the_mouse() {
    let mut h = Harness::connected(Lang::En);
    let id = first_page(&mut h, 500, true);
    h.sent();
    h.draw(160, 45);
    let next = h.app.layout.page_next;
    assert_eq!(next.width, 1);
    h.mouse(MouseEventKind::Down(MouseButton::Left), next.x, next.y);
    assert_eq!(fetches(&h.sent()), 1);
    h.tab_db(0, DbEvent::Page { id, columns: None, rows: page(500, 500), more: true, elapsed: SEC / 100 });
    assert_eq!(first_shown(&h).as_deref(), Some("500"));
    h.draw(160, 45);
    let prev = h.app.layout.page_prev;
    h.mouse(MouseEventKind::Down(MouseButton::Left), prev.x, prev.y);
    assert_eq!(first_shown(&h).as_deref(), Some("0"));
    assert!(h.sent().is_empty(), "the first page came from the fetched rows");
    // Icons on: Nerd Font carets.
    h.app.icons = datarig_core::config::IconsSetting::On;
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("\u{f0d9} (page 1 / ? · ") && title.contains(") \u{f0da}"), "{title}");
}

/// Past a closed portal nothing but a plain `SELECT` is run again: anything else is refused
/// with the reason and nothing is sent.
#[test]
fn a_statement_off_the_allowlist_is_never_run_again() {
    for (sql, why) in [
        ("SELECT nextval('s') FROM generate_series(1, 2000)", "it calls nextval"),
        ("SELECT * FROM t FOR UPDATE", "it may write, lock rows or act on the server"),
        ("WITH d AS (DELETE FROM t WHERE id > 0 RETURNING *) SELECT * FROM d", "it may write"),
        ("SELECT myschema.f(x) FROM t", "a function that is not a built-in"),
    ] {
        let mut h = Harness::connected(Lang::En);
        h.app.tab_mut().editor = Editor::new(sql);
        let id = first_page(&mut h, 500, true);
        if h.overlay_kind().is_some() {
            // The data-modifying WITH asks first: confirmed.
            h.keys("y");
            let index = h.app.tabs.active_index();
            let columns = Some(vec![meta("id", "int8", true, false)]);
            let id = h.app.tab().exec.query_id;
            h.tab_db(index, DbEvent::Page { id, columns, rows: page(0, 500), more: true, elapsed: SEC });
        }
        let _ = id;
        h.sent();
        h.advance(30 * SEC);
        assert_eq!(close_requests(&h.sent()).len(), 1, "{sql}");
        assert!(!h.screen(160, 45).contains("runs the SELECT again"), "{sql}");
        h.key(KeyCode::Tab);
        h.keys("n");
        assert!(resumes(&h.sent()).is_empty(), "{sql}: nothing is run again");
        let status = h.status(220, 45);
        assert!(
            status.contains("Paging closed and this statement is not run again for you") && status.contains(why),
            "{sql}: {status}"
        );
    }
}

/// A result whose columns changed when it ran again gets nothing added; its portal goes.
#[test]
fn rows_run_again_with_other_columns_are_not_added() {
    let mut h = Harness::connected(Lang::En);
    let id = first_page(&mut h, 500, true);
    h.advance(30 * SEC);
    h.sent();
    h.key(KeyCode::Tab);
    h.keys("n");
    let (rid, _, _) = resumes(&h.sent())[0].clone();
    assert_ne!(rid, id);
    let columns = Some(vec![meta("id", "text", false, false)]);
    h.tab_db(0, DbEvent::Page { id: rid, columns, rows: page(500, 500), more: true, elapsed: SEC });
    assert!(matches!(&h.app.tab().results, Results::Rows(rs) if rs.rows.len() == 500));
    assert_eq!(close_requests(&h.sent()), [rid]);
    assert!(h.status(160, 45).contains("Not added: the statement's columns changed"));
    assert_eq!(first_shown(&h).as_deref(), Some("0"));
}

/// Paging past a closed portal happens only on the session and binding the result came from:
/// after the tab's connection was lost (or switched), the rows stay and it says to run again.
#[test]
fn a_result_of_another_session_is_not_run_again() {
    let mut h = Harness::connected(Lang::En);
    first_page(&mut h, 500, true);
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    h.sent();
    h.key(KeyCode::Tab);
    h.keys("n");
    let sent = h.sent();
    assert!(resumes(&sent).is_empty() && fetches(&sent) == 0, "{sent:?}");
    assert!(h.status(200, 45).contains("This result's session is gone"));
    h.keys("#");
    assert!(counts(&h.sent()).is_empty());
}

/// `#` counts the rows only when asked: the count query of the statement, announced, answered
/// once; the title shows the pages then. Off the allowlist it is refused; a complete result is
/// counted already; a cancel says so.
#[test]
fn counting_is_asked_for_announced_and_shown() {
    let mut h = Harness::connected(Lang::En);
    let id = first_page(&mut h, 500, true);
    h.sent();
    h.key(KeyCode::Tab);
    h.keys("#");
    let sent = h.sent();
    let [(cid, sql)] = &counts(&sent)[..] else { panic!("{sent:?}") };
    assert_eq!(*cid, id);
    assert_eq!(sql, "SELECT pg_catalog.count(*) FROM (\nSELECT * FROM shop.users WHERE id <= 8\n) AS datarig_count");
    // In the transaction that holds the result's portal: no time limit (its settings stay).
    assert!(sent.iter().any(|c| matches!(c, DbCommand::Count { limit: None, .. })), "{sent:?}");
    // Announced (the status bar says it is counting while it runs).
    let note = h.app.tab().exec.run.notes.last().map(|n| n.render(&h.app.i18n).to_string()).unwrap_or_default();
    assert!(
        note.starts_with(
            "Counting rows (no time limit while the result is held open), sent for you: SELECT pg_catalog.count(*) FROM ("
        ),
        "{note}"
    );
    assert!(h.status(200, 45).contains("counting…"));
    assert!(results_title(&mut h, 160, 45).contains("counting…"));
    assert!(h.app.tab_busy(h.app.tab().id), "nothing else runs meanwhile");
    // Outside the user's block: of the rows committed now.
    h.tab_db(0, DbEvent::Counted { id, result: Ok(1234), snapshot: false });
    assert!(h.app.tab().exec.running.is_none());
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("(page 1 / 3 · 30s · 1,234 rows now)"), "{title}");
    assert!(h.status(160, 45).contains("Counted now: 1,234 rows (may differ from the pages)"));
    // Messages keep what was sent for the user.
    h.keys("H");
    let screen = h.screen(200, 45);
    assert!(screen.contains("Counting rows (no time limit") && screen.contains("Counted now: 1,234 rows"), "{screen}");
    h.keys("L");
    // A cancel.
    h.keys("#");
    assert_eq!(counts(&h.sent()).len(), 1);
    h.ctrl('c');
    assert!(h.session_cancelled(1));
    h.tab_db(0, DbEvent::Counted { id, result: Err(DbError::Cancelled), snapshot: false });
    assert!(h.status(160, 45).contains("Count cancelled"));
    // A late or stale answer changes nothing.
    h.tab_db(0, DbEvent::Counted { id: id + 9, result: Ok(1), snapshot: true });
    assert!(results_title(&mut h, 160, 45).contains("1,234 rows now"));

    // Off the allowlist: refused with the reason, nothing sent.
    let mut h = Harness::connected(Lang::En);
    h.app.tab_mut().editor = Editor::new("SELECT random() FROM generate_series(1, 5000)");
    first_page(&mut h, 500, true);
    h.sent();
    h.key(KeyCode::Tab);
    h.keys("#");
    assert!(counts(&h.sent()).is_empty());
    assert!(h.status(200, 45).contains("Rows are not counted for you: it calls random"));
    // Complete: nothing to count.
    let mut h = Harness::connected(Lang::En);
    first_page(&mut h, 8, false);
    h.sent();
    h.key(KeyCode::Tab);
    h.keys("#");
    assert!(counts(&h.sent()).is_empty());
    assert!(h.status(160, 45).contains("Every row is fetched already: 8 rows"));
}

/// The checks of a run apply to what the app sends for the user: a policy that became read-only
/// after the tab's session opened refuses the count and the re-run (reconnect first).
#[test]
fn a_read_only_policy_applies_to_counts_and_re_runs() {
    let mut h = Harness::connected(Lang::En);
    first_page(&mut h, 500, true);
    h.sent();
    h.app.policies.insert("default", Policy { read_only: true, ..Policy::default() });
    h.key(KeyCode::Tab);
    h.keys("#");
    assert!(counts(&h.sent()).is_empty());
    let status = h.status(220, 45);
    assert!(status.contains("read-only") || status.contains("connect"), "{status}");
    h.advance(30 * SEC);
    h.sent();
    h.keys("n");
    assert!(resumes(&h.sent()).is_empty());
}

/// Another statement run in the tab ends the portal; its rows stay when it returned none, and the next page past them runs the SELECT again.
#[test]
fn a_run_without_rows_closes_the_portal_but_keeps_the_rows() {
    let mut h = Harness::connected(Lang::En);
    first_page(&mut h, 500, true);
    h.app.tab_mut().editor = Editor::new("SET work_mem = '8MB'");
    h.sent();
    h.ctrl('e');
    let qid = h.app.tab().exec.query_id;
    assert_eq!(h.app.tab().exec.paging, Paging::Replaced);
    h.tab_db(0, DbEvent::Done { id: qid, outcome: Outcome::Command("SET".into()), elapsed: SEC });
    h.key(KeyCode::Tab);
    h.keys("L"); // back from Messages to the kept rows
    assert_eq!(first_shown(&h).as_deref(), Some("0"));
    let screen = h.screen(160, 45);
    assert!(screen.contains("paging closed: n runs the SELECT again"), "{screen}");
    h.sent();
    h.keys("n");
    let r = resumes(&h.sent());
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].2, 500);
}

/// Unknown is not absent: a fetch of the next page that is cancelled (`Ctrl+C`), fails, or whose
/// cancel is never answered leaves the rows fetched, and the result never claims to be complete
/// (no "last page", no "every row is fetched", `?` pages): the next page goes the way of a
/// closed portal (run again for a plain `SELECT`), and `#` counts.
#[test]
fn a_stopped_fetch_keeps_the_result_incomplete() {
    for cancelled in [true, false] {
        let mut h = Harness::connected(Lang::En);
        h.app.detail.visible = false;
        let id = first_page(&mut h, 500, true);
        h.sent();
        h.key(KeyCode::Tab); // results
        h.keys("n");
        assert_eq!(fetches(&h.sent()), 1);
        let error = if cancelled {
            h.ctrl('c');
            assert!(h.session_cancelled(1));
            DbError::Server("ERROR: canceling statement due to user request".into())
        } else {
            DbError::Server("ERROR: division by zero".into())
        };
        h.tab_db(0, DbEvent::Failed { id, error, cancelled });
        assert!(h.app.tab().exec.running.is_none());
        assert!(matches!(&h.app.tab().results, Results::Rows(rs) if rs.rows.len() == 500 && rs.more), "{cancelled}");
        assert!(h.app.tab().exec.paging.closed(), "the portal is gone, the rows may go on");
        let title = results_title(&mut h, 160, 45);
        assert!(
            title.contains("Results · rows 1–500") && title.contains("(page 1 / ? · # count · paging closed)"),
            "{cancelled}: {title}"
        );
        let screen = h.screen(160, 45);
        assert!(screen.contains("Showing 500 rows · paging closed: n runs the SELECT again"), "{screen}");
        // `#` counts: the result is not complete.
        h.app.transient = None;
        h.keys("#");
        let sent = h.sent();
        assert_eq!(counts(&sent).len(), 1, "{cancelled}: {sent:?}");
        assert!(!h.status(200, 45).contains("Every row is fetched already"));
        h.tab_db(0, DbEvent::Counted { id, result: Ok(1600), snapshot: false });
        assert!(results_title(&mut h, 160, 45).contains("(page 1 / 4 · paging closed · 1,600 rows now)"));
        // `n` runs the SELECT again past the rows it has (never "last page").
        h.keys("n");
        let sent = h.sent();
        let [(rid, _, skip)] = &resumes(&sent)[..] else { panic!("{cancelled}: {sent:?}") };
        assert_eq!(*skip, 500);
        assert!(!h.status(200, 45).contains("Last page"));
        let columns = Some(vec![meta("id", "int8", true, false)]);
        h.tab_db(0, DbEvent::Page { id: *rid, columns, rows: page(500, 500), more: true, elapsed: SEC });
        assert_eq!(first_shown(&h).as_deref(), Some("500"));
    }

    // Off the allowlist: the next page is refused with the reason, not "last page".
    let mut h = Harness::connected(Lang::En);
    h.app.tab_mut().editor = Editor::new("SELECT random() FROM generate_series(1, 5000)");
    let id = first_page(&mut h, 500, true);
    h.sent();
    h.key(KeyCode::Tab);
    h.keys("n");
    h.ctrl('c');
    h.tab_db(0, DbEvent::Failed { id, error: DbError::Server("canceled".into()), cancelled: true });
    let screen = h.screen(200, 45);
    assert!(screen.contains("Showing 500 rows · fetching the next page stopped (failed or cancelled)"), "{screen}");
    h.app.transient = None;
    h.keys("n");
    assert!(resumes(&h.sent()).is_empty());
    let status = h.status(220, 45);
    assert!(status.contains("not run again for you (it calls random,") && !status.contains("Last page"), "{status}");

    // A cancel the session never answers: the session is closed, the rows stay, and the result
    // is still not complete (its session is gone, so nothing is fetched for it).
    let mut h = Harness::connected(Lang::En);
    first_page(&mut h, 500, true);
    h.sent();
    h.key(KeyCode::Tab);
    h.keys("n");
    h.ctrl('c');
    h.advance(60 * SEC);
    assert!(h.app.tab().exec.running.is_none());
    assert!(matches!(&h.app.tab().results, Results::Rows(rs) if rs.more));
    assert!(results_title(&mut h, 160, 45).contains("(page 1 / ?"));
    h.app.transient = None;
    h.keys("n");
    let status = h.status(220, 45);
    assert!(status.contains("This result's session is gone") && !status.contains("Last page"), "{status}");
    h.keys("#");
    assert!(!h.status(220, 45).contains("Every row is fetched already"));
}

/// The server's side of the allowlist (asked by the driver right before) refuses a re-run or a
/// count: said with the reason, nothing is added, and the line below the rows no longer offers
/// to run the SELECT again.
#[test]
fn a_refusal_of_the_server_side_of_the_allowlist_is_said() {
    use datarig_core::sql::risk::repeat::NotRepeatable;
    let mut h = Harness::connected(Lang::En);
    h.app.detail.visible = false;
    let id = first_page(&mut h, 500, true);
    h.sent();
    h.key(KeyCode::Tab);
    h.keys("#");
    let why = NotRepeatable::Shadowed("abs".into());
    h.tab_db(0, DbEvent::Counted { id, result: Err(DbError::NotRepeatable(why)), snapshot: false });
    let status = h.status(220, 45);
    assert!(
        status.contains("Rows are not counted for you: a function or operator of the database's own is also named abs"),
        "{status}"
    );
    h.advance(30 * SEC);
    h.sent();
    assert!(h.screen(160, 45).contains("n runs the SELECT again"));
    h.keys("n");
    let (rid, _, _) = resumes(&h.sent())[0].clone();
    let error = DbError::NotRepeatable(NotRepeatable::NotATable("zz_v".into()));
    h.tab_db(0, DbEvent::Failed { id: rid, error, cancelled: false });
    assert!(matches!(&h.app.tab().results, Results::Rows(rs) if rs.rows.len() == 500 && rs.more));
    let status = h.status(220, 45);
    assert!(status.contains("not run again for you (it reads zz_v, which is not a table"), "{status}");
    let screen = h.screen(160, 45);
    assert!(screen.contains("paging closed after idle: re-run to load more"), "{screen}");
}

/// At 80 columns a closed portal's title keeps the page number (the arrows go first, then the
/// state, which the line below the rows says too), in both languages.
#[test]
fn a_narrow_closed_title_keeps_the_page_number() {
    for lang in [Lang::En, Lang::Ko] {
        let mut h = Harness::connected(lang);
        let id = first_page(&mut h, 500, true);
        h.key(KeyCode::Tab);
        h.keys("n");
        h.tab_db(0, DbEvent::Page { id, columns: None, rows: page(500, 500), more: true, elapsed: SEC / 100 });
        h.advance(30 * SEC);
        assert_eq!(h.app.tab().exec.paging, Paging::ClosedIdle);
        let title = results_title(&mut h, 80, 24);
        assert!(title.contains("(2/?"), "{lang:?}: {title}");
        assert_eq!(datarig_tui::text::width(&title), 80, "{title}");
        // Wide: the whole state.
        let wide = results_title(&mut h, 160, 45);
        let i18n = datarig_i18n::I18n::new(lang);
        let closed = i18n.label(datarig_i18n::Label::ResultsTitlePagingClosed).to_string();
        assert!(wide.contains(&closed), "{lang:?}: {wide}");
    }
}

/// A count or a fetch of the next page that a connection switch stops ends with a note of its
/// own in the status bar and the Messages (one terminal note per request): "Counting rows, sent
/// for you" is never the last word.
#[test]
fn a_connection_switch_ends_a_count_or_a_fetch_with_a_note() {
    for (key, want) in [
        ("#", "Count stopped: the tab switched to another connection"),
        ("n", "Fetching the next page stopped: the tab switched to another connection"),
    ] {
        let mut h = Harness::connected(Lang::En);
        first_page(&mut h, 500, true);
        h.key(KeyCode::Tab);
        h.keys(key);
        assert!(h.app.tab().exec.running.is_some(), "{key}");
        h.keys(" cs");
        h.keys("y");
        h.type_text("local");
        h.key(KeyCode::Enter);
        assert!(h.app.tab().exec.running.is_none(), "{key}");
        h.app.transient = None;
        let status = h.status(220, 45);
        assert!(status.contains(want), "{key}: {status}");
        let last = h.app.tab().exec.run.notes.last().map(|n| n.render(&h.app.i18n).to_string());
        assert_eq!(last.as_deref(), Some(want), "{key}");
        assert!(matches!(&h.app.tab().results, Results::Rows(rs) if rs.more), "{key}: still not complete");
    }
}

/// A count says whether it is of the rows being paged. It is only when the
/// driver counted in a transaction with one snapshot (`snapshot`) that is the user's block every
/// page was read in. Otherwise it is of the rows committed when it ran, and says so: "Counted
/// now: … (may differ from the pages)", and "rows now" in the title; also outside the user's
/// block while the portal is open (the app pages as psql does, at the session's isolation).
#[test]
fn a_count_says_when_it_may_differ_from_the_pages() {
    let now = "Counted now: 1,100 rows (may differ from the pages)";
    // (i) The portal's own transaction, outside the user's block: counted now, whatever the
    // isolation the server said.
    for snapshot in [false, true] {
        let mut h = Harness::connected(Lang::En);
        let id = first_page(&mut h, 500, true);
        h.key(KeyCode::Tab);
        h.keys("#");
        h.tab_db(0, DbEvent::Counted { id, result: Ok(1100), snapshot });
        assert!(h.status(200, 45).contains(now), "{snapshot}: {}", h.status(200, 45));
        assert!(results_title(&mut h, 160, 45).contains("· 1,100 rows now)"));
    }
    // (ii) The portal in the user's block at READ COMMITTED: counted now.
    let mut h = Harness::connected(Lang::En);
    h.tab_db(0, DbEvent::Block(true));
    let id = first_page(&mut h, 500, true);
    h.key(KeyCode::Tab);
    h.keys("#");
    h.tab_db(0, DbEvent::Counted { id, result: Ok(1100), snapshot: false });
    assert!(h.status(200, 45).contains(now), "{}", h.status(200, 45));
    assert!(results_title(&mut h, 160, 45).contains("· 1,100 rows now)"));
    let note = h.app.tab().exec.run.notes.last().map(|n| n.render(&h.app.i18n).to_string());
    assert_eq!(note.as_deref(), Some(now), "said in the Messages too");
    // (iii) The user's block at REPEATABLE READ: the pages' count, also once the portal ended
    // (every page was read in that block).
    for open in [true, false] {
        let mut h = Harness::connected(Lang::En);
        h.tab_db(0, DbEvent::Block(true));
        let id = first_page(&mut h, 500, true);
        if !open {
            h.app.tab_mut().exec.paging = Paging::Replaced;
        }
        h.key(KeyCode::Tab);
        h.keys("#");
        h.tab_db(0, DbEvent::Counted { id, result: Ok(1000), snapshot: true });
        assert!(h.status(200, 45).contains("Counted: 1,000 rows"), "{open}: {}", h.status(200, 45));
    }
    // After the portal closed, outside a transaction: counted now.
    let mut h = Harness::connected(Lang::En);
    let id = first_page(&mut h, 500, true);
    h.advance(30 * SEC);
    h.key(KeyCode::Tab);
    h.keys("#");
    h.tab_db(0, DbEvent::Counted { id, result: Ok(1100), snapshot: false });
    assert!(h.status(200, 45).contains(now));
    // Pages read outside the block, counted in a REPEATABLE READ block later: not the pages'.
    let mut h = Harness::connected(Lang::En);
    let id = first_page(&mut h, 500, true);
    h.advance(30 * SEC);
    h.tab_db(0, DbEvent::Block(true));
    h.key(KeyCode::Tab);
    h.keys("#");
    h.tab_db(0, DbEvent::Counted { id, result: Ok(1100), snapshot: true });
    assert!(h.status(200, 45).contains(now));
    // Korean, from the catalog.
    let mut h = Harness::connected(Lang::Ko);
    let id = first_page(&mut h, 500, true);
    h.advance(30 * SEC);
    h.key(KeyCode::Tab);
    h.keys("#");
    h.tab_db(0, DbEvent::Counted { id, result: Ok(1100), snapshot: false });
    let ko = datarig_i18n::I18n::new(Lang::Ko).msg(&datarig_i18n::Msg::ResultsCountDoneNow { count: 1100 }).to_string();
    assert!(h.status(200, 45).contains(&ko));
}

/// The wheel scrolls the grid's view (three rows a notch), as
/// a browser does: the selected cell stays on its data row, also off screen, the view
/// stops at the ends of the page and fetches nothing; the next key brings the view back to the
/// selection. Shift+wheel and a sideways wheel scroll the view sideways, four characters an
/// event.
#[test]
fn the_wheel_scrolls_the_view_not_the_selection() {
    let mut h = Harness::connected(Lang::En);
    let wide: Vec<_> = (0..30).map(|i| meta(&format!("column_{i:02}"), "text", false, false)).collect();
    h.ctrl('e');
    let id = h.app.tab().exec.query_id;
    let rows: Vec<Vec<Option<String>>> =
        (0..500).map(|r| (0..30).map(|c| Some(format!("r{r}c{c}"))).collect()).collect();
    h.tab_db(0, DbEvent::TxOpen(true));
    h.tab_db(0, DbEvent::Page { id, columns: Some(wide), rows, more: true, elapsed: Duration::from_millis(2) });
    h.sent();
    h.draw(120, 40);
    h.app.focus = datarig_tui::app::Focus::Results;
    let r = h.app.layout.results;
    let (x, y) = (r.x + r.width / 2, r.y + r.height / 2);
    assert_eq!((h.app.tab().grid.row, h.app.tab().grid.top), (0, 0));
    for _ in 0..3 {
        h.mouse(MouseEventKind::ScrollDown, x, y);
    }
    h.draw(120, 40);
    let g = &h.app.tab().grid;
    assert_eq!((g.row, g.top), (0, 9), "three rows a notch; the selection stays on row 1");
    assert!(!h.screen(120, 40).contains("r3c0") && h.screen(120, 40).contains("r9c0"), "rows 1-9 are off screen");
    // Up past the top stops at the first row.
    for _ in 0..10 {
        h.mouse(MouseEventKind::ScrollUp, x, y);
    }
    h.draw(120, 40);
    assert_eq!(h.app.tab().grid.top, 0);
    // Down past the end stops at the page's last screen; nothing is fetched.
    for _ in 0..500 {
        h.mouse(MouseEventKind::ScrollDown, x, y);
    }
    h.draw(120, 40);
    let g = &h.app.tab().grid;
    assert_eq!(g.top, 500 - g.page_rows, "clamped at the end of the page");
    assert_eq!(g.row, 0);
    assert_eq!(fetches(&h.sent()), 0, "the wheel never fetches");
    // A key brings the view back to the selection.
    h.keys("j");
    h.draw(120, 40);
    let g = &h.app.tab().grid;
    assert_eq!((g.row, g.top), (1, 1));
    // Shift+wheel and the sideways wheel scroll sideways by characters; the selected column
    // stays.
    use ratatui::crossterm::event::{KeyModifiers, MouseEvent};
    h.app.handle_event(ratatui::crossterm::event::Event::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: x,
        row: y,
        modifiers: KeyModifiers::SHIFT,
    }));
    h.mouse(MouseEventKind::ScrollRight, x, y);
    h.draw(120, 40);
    let g = &h.app.tab().grid;
    assert_eq!((g.col, g.x_off), (0, 8));
    // Each column is "│ " + 9 characters + " ": the first one shows its last characters.
    let t = h.draw(120, 40);
    let header = row_text(t.backend().buffer(), h.app.tab().grid.data_y - 2);
    assert!(header.contains("│    _00 │ column_01 │") && !header.contains("column_00"), "{header}");
    h.mouse(MouseEventKind::ScrollLeft, x, y);
    h.draw(120, 40);
    assert_eq!(h.app.tab().grid.x_off, 4);
    // A key on a column whole on screen leaves the view; one on a cut column shows it whole.
    h.keys("l");
    h.draw(120, 40);
    let g = &h.app.tab().grid;
    assert_eq!((g.col, g.x_off), (1, 4), "column 1 is whole on screen: the view stays");
    h.keys("h");
    h.draw(120, 40);
    let g = &h.app.tab().grid;
    assert_eq!((g.col, g.x_off), (0, 0), "a key shows the selected column whole again");
}

/// After the tab switched its database or schema, `n` is refused (the
/// result's session is gone), so the footer no longer says "n runs the SELECT again".
#[test]
fn the_run_again_hint_goes_with_the_session() {
    let mut h = Harness::connected(Lang::En);
    h.app.detail.visible = false;
    first_page(&mut h, 500, true);
    h.advance(31 * SEC);
    assert_eq!(h.app.tab().exec.paging, Paging::ClosedIdle);
    h.tab_db(0, DbEvent::TxOpen(false));
    assert!(h.screen(160, 45).contains("paging closed: n runs the SELECT again"));
    h.command("use .shop");
    let screen = h.screen(160, 45);
    assert!(h.status(160, 45).contains("Showing 500 rows · paging closed"), "{screen}");
    assert!(!screen.contains("runs the SELECT again"), "{screen}");
    h.sent();
    h.key(KeyCode::Tab);
    h.keys("n");
    assert!(resumes(&h.sent()).is_empty(), "refused");
    assert!(h.status(200, 45).contains("This result's session is gone"));
}

/// Run the statement under the cursor and answer as the driver does when nothing is held
/// (`paging = "no_hold"`, the default): `Released`, then a first page of `n` rows with more after
/// it, and no transaction reported open. Returns the statement id.
fn first_page_released(h: &mut Harness, n: usize) -> u64 {
    h.ctrl('e');
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    let columns = Some(vec![meta("id", "int8", true, false)]);
    h.tab_db(index, DbEvent::Released { id });
    h.tab_db(index, DbEvent::Page { id, columns, rows: page(0, n), more: true, elapsed: Duration::from_millis(2) });
    id
}

/// By default the app asks for nothing to be held, and a result whose portal the driver
/// released says so: no countdown, no timer, no close request ever; the title says the next
/// page runs again and the footer says nothing is held. `n` runs the SELECT again for the next
/// page (announced as such), whose answer is released too and continues the result.
#[test]
fn a_result_not_held_pages_by_running_its_select_again() {
    let mut h = Harness::connected(Lang::En);
    h.app.detail.visible = false;
    let id = first_page_released(&mut h, 500);
    let sent = h.sent();
    assert!(
        sent.iter().any(|c| matches!(c, DbCommand::Execute { id: i, paging: PagingMode::NoHold, .. } if *i == id)),
        "{sent:?}"
    );
    assert_eq!(h.app.tab().exec.paging, Paging::Released);
    assert!(!h.app.tab().exec.tx_open);
    assert!(!h.app.needs_tick(), "nothing counts down");
    assert_eq!(h.app.next_tick(h.clock.now()), None);
    let title = results_title(&mut h, 160, 45);
    assert!(
        title.contains("Results · rows 1–500") && title.contains("(page 1 / ? · # count · next page re-runs) ›"),
        "{title}"
    );
    let screen = h.screen(160, 45);
    assert!(
        screen.contains(
            "Showing 500 rows · nothing is held open on the server: n runs the SELECT again for the next page"
        ),
        "{screen}"
    );
    h.advance(3600 * SEC);
    assert!(h.sent().is_empty(), "no close request, no fetch: nothing is open");

    h.key(KeyCode::Tab); // results
    h.keys("n");
    let sent = h.sent();
    assert_eq!(fetches(&sent), 0, "nothing to fetch from");
    let [(rid, sql, skip)] = &resumes(&sent)[..] else { panic!("{sent:?}") };
    assert_eq!((sql.as_str(), *skip), ("SELECT * FROM shop.users WHERE id <= 8", 500));
    let status = h.app.tab().status.as_ref().map(|n| n.render(&h.app.i18n).to_string()).unwrap_or_default();
    assert!(
        status
            .contains("Ran the SELECT again for rows 501–1,000 (nothing is held open between pages); without ORDER BY"),
        "{status}"
    );
    assert!(
        h.app.tab().exec.run.notes.iter().any(|n| matches!(n.msg, datarig_i18n::Msg::ResultsPageRerunUnordered { .. }))
    );
    let columns = Some(vec![meta("id", "int8", true, false)]);
    h.tab_db(0, DbEvent::Released { id: *rid });
    h.tab_db(0, DbEvent::Page { id: *rid, columns, rows: page(500, 500), more: true, elapsed: SEC / 100 });
    assert_eq!(first_shown(&h).as_deref(), Some("500"));
    assert!(matches!(&h.app.tab().results, Results::Rows(rs) if rs.rows.len() == 1000 && rs.more));
    assert_eq!(h.app.tab().exec.paging, Paging::Released);
    let title = results_title(&mut h, 160, 45);
    assert!(
        title.contains("Results · rows 501–1,000") && title.contains("(page 2 / ? · # count · next page re-runs)"),
        "{title}"
    );
    // Nothing that would need the portal runs: the rest cannot be fetched for a copy, shown
    // dimmed with why; picking it says so in full.
    let (x, y) = (h.app.tab().grid.hit_cols[0].0 + 2, h.app.tab().grid.data_y);
    h.mouse(MouseEventKind::Down(MouseButton::Right), x, y);
    let screen = h.screen(160, 45);
    assert!(screen.contains("more on the server"), "{screen}");
    let fetch = "Fetch all, then copy ▸";
    assert!(!h.menu_labels().iter().any(|l| l == fetch), "{:?}", h.menu_labels());
    let dimmed: Vec<(String, String)> =
        h.app.menu_dimmed_rows().into_iter().map(|(l, why)| (l.to_string(), why)).filter(|(l, _)| l == fetch).collect();
    assert_eq!(dimmed, [(fetch.to_string(), "not held open".to_string())]);
    let n = h.app.menu_dimmed_notice(fetch).expect("dimmed");
    assert_eq!(n.msg, datarig_i18n::Label::CopyFetchNoHold.into());
    h.key(KeyCode::Esc);
    h.advance(3600 * SEC);
    assert!(close_requests(&h.sent()).is_empty());
}

/// A statement that is not run again for the user, not held: its first page is all there is,
/// and the app says why and what to do (LIMIT/OFFSET, or the hold policy), in the status bar,
/// in Messages, in the title and below the rows; the next page is refused with the same advice
/// and nothing is sent.
#[test]
fn a_result_not_held_that_is_not_run_again_shows_its_first_page_only() {
    let mut h = Harness::connected(Lang::En);
    h.app.detail.visible = false;
    h.app.tab_mut().editor = Editor::new("SELECT random() FROM generate_series(1, 5000)");
    first_page_released(&mut h, 500);
    h.sent();
    let status = h.status(400, 45);
    assert!(
        status.contains("First 500 rows only: the statement stopped after its first page")
            && status.contains("nothing is held open on the server")
            && status.contains("it calls random")
            && status.contains("LIMIT/OFFSET, or set paging = \"hold\" in the profile's environment"),
        "{status}"
    );
    assert!(h.app.tab().exec.run.notes.iter().any(|n| matches!(n.msg, datarig_i18n::Msg::ResultsFirstPageOnly { .. })));
    assert!(results_title(&mut h, 160, 45).contains("(page 1 / ? · first page only)"));
    let screen = h.screen(200, 45);
    assert!(screen.contains("Showing the first 500 rows only · this statement is not run again for you"), "{screen}");
    h.key(KeyCode::Tab);
    h.keys("n");
    assert!(h.sent().is_empty(), "nothing is sent");
    let status = h.status(400, 45);
    assert!(
        status.contains("Only the first page was read: the statement stopped there and is not run again for you")
            && status.contains("paging = \"hold\""),
        "{status}"
    );
}

/// `paging = "hold"`: the app asks the driver to hold the portal (today's behaviour before
/// no-hold became the default), and a page with more rows counts down to the idle close.
#[test]
fn a_hold_policy_asks_for_the_portal_to_be_held() {
    let mut cfg = test_db_config();
    cfg.connections[0].policy = Some("browse".into());
    cfg.policies.insert("browse", Policy { paging: PagingMode::Hold, ..Policy::default() });
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    let id = first_page(&mut h, 500, true);
    let sent = h.sent();
    assert!(
        sent.iter().any(|c| matches!(c, DbCommand::Execute { id: i, paging: PagingMode::Hold, .. } if *i == id)),
        "{sent:?}"
    );
    assert!(matches!(h.app.tab().exec.paging, Paging::Open { in_block: false, .. }));
    assert!(results_title(&mut h, 160, 45).contains("(page 1 / ? · # count · 30s)"));
    h.advance(30 * SEC);
    assert_eq!(close_requests(&h.sent()), [id]);
    // Past the closed portal the statement runs again, held again.
    h.key(KeyCode::Tab);
    h.keys("n");
    let sent = h.sent();
    assert!(sent.iter().any(|c| matches!(c, DbCommand::Resume { paging: PagingMode::Hold, .. })), "{sent:?}");
}

/// `Released` counts only for the run it names, and only for that run's first page: one of an
/// earlier run is ignored (the page stays held), one followed by the run's failure leaves
/// nothing behind for the next run, and a write not held says its changes are complete instead
/// of suggesting to page it.
#[test]
fn released_goes_with_its_own_run_only() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('e');
    let id = h.app.tab().exec.query_id;
    h.tab_db(0, DbEvent::Released { id: id - 1 });
    let columns = Some(vec![meta("id", "int8", true, false)]);
    h.tab_db(0, DbEvent::Page { id, columns: columns.clone(), rows: page(0, 500), more: true, elapsed: SEC / 100 });
    assert!(matches!(h.app.tab().exec.paging, Paging::Open { .. }), "an earlier run's Released is not this one's");
    // Released, then the run fails: the next run's page is held.
    h.ctrl('e');
    let id = h.app.tab().exec.query_id;
    h.tab_db(0, DbEvent::Released { id });
    h.tab_db(0, DbEvent::Failed { id, error: DbError::Server("ERROR: boom".into()), cancelled: false });
    assert!(!h.app.tab().exec.released);
    h.ctrl('e');
    let id = h.app.tab().exec.query_id;
    h.tab_db(0, DbEvent::Page { id, columns: columns.clone(), rows: page(0, 500), more: true, elapsed: SEC / 100 });
    assert!(matches!(h.app.tab().exec.paging, Paging::Open { .. }));
    // A write not held: its changes are complete, and running it again would write again.
    h.app.tab_mut().editor =
        Editor::new("INSERT INTO shop.users (email) SELECT 'x' FROM generate_series(1, 900) RETURNING id");
    h.sent();
    h.ctrl('e');
    if h.app.overlays.run_confirm().is_some() {
        h.keys("y");
    }
    let id = h.app.tab().exec.query_id;
    h.tab_db(0, DbEvent::Released { id });
    h.tab_db(0, DbEvent::Page { id, columns, rows: page(0, 500), more: true, elapsed: SEC / 100 });
    assert_eq!(h.app.tab().exec.paging, Paging::Released);
    let status = h.status(400, 45);
    assert!(status.contains("changes are committed in full") && !status.contains("LIMIT/OFFSET"), "{status}");
    h.key(KeyCode::Tab);
    h.keys("n");
    assert!(resumes(&h.sent()).is_empty());
    let status = h.status(400, 45);
    assert!(status.contains("Running it again would change rows again"), "{status}");
}

/// `EXPLAIN ANALYZE` of a write is rolled back: a long plan that is not held never says the
/// statement's changes are committed.
#[test]
fn a_long_explain_analyze_of_a_write_is_not_called_committed() {
    let mut h = Harness::connected(Lang::En);
    h.app.tab_mut().editor = Editor::new("EXPLAIN ANALYZE UPDATE shop.users SET email = email WHERE id < 0");
    h.sent();
    h.ctrl('e');
    if h.app.overlays.run_confirm().is_some() {
        h.keys("y");
    }
    let id = h.app.tab().exec.query_id;
    let columns = Some(vec![meta("QUERY PLAN", "text", false, false)]);
    h.tab_db(0, DbEvent::Released { id });
    h.tab_db(0, DbEvent::Page { id, columns, rows: page(0, 500), more: true, elapsed: SEC / 100 });
    let status = h.status(400, 45);
    assert!(!status.contains("committed in full"), "{status}");
    h.key(KeyCode::Tab);
    h.keys("n");
    let status = h.status(400, 45);
    assert!(!status.contains("committed in full") && !status.contains("change rows again"), "{status}");
}

/// The title's paging arrows light up under the pointer, and go out when it leaves.
#[test]
fn the_title_arrows_light_up_under_the_pointer() {
    let mut h = Harness::connected(Lang::En);
    first_page(&mut h, 500, true);
    h.draw(160, 45);
    let next = h.app.layout.page_next;
    assert!(next.width > 0, "the arrows are drawn");
    h.mouse(MouseEventKind::Moved, next.x, next.y);
    assert!(!h.app.take_idle_event(), "a frame");
    assert_eq!(h.app.pointer_on, Some(datarig_tui::app::hover::PointerOn::PageNext));
    let sel = datarig_tui::theme::DARK.selection.bg.unwrap();
    let t = h.draw(160, 45);
    assert_eq!(t.backend().buffer()[(next.x, next.y)].bg, sel);
    h.mouse(MouseEventKind::Moved, next.x, next.y + 3);
    assert!(!h.app.take_idle_event());
    let t = h.draw(160, 45);
    assert_ne!(t.backend().buffer()[(next.x, next.y)].bg, sel);
}

/// A table tab of `shop.users`, listed by the explorer with `rows` estimated (`None`: the server
/// has no estimate, as PostgreSQL's `reltuples = -1`), answered with a first page of 500 rows
/// and more after it, nothing held (the default).
fn users_table(h: &mut Harness, rows: Option<u64>) {
    use datarig_core::driver::SchemaObjects;
    use datarig_core::driver::structure::RelationStats;
    h.key(KeyCode::BackTab);
    h.keys("jjjj"); // profile -> its database -> analytics -> public -> shop
    h.key(KeyCode::Char('l'));
    let stats = [("users".to_string(), RelationStats { rows, bytes: Some(8_192) })].into();
    let objects = SchemaObjects { tables: vec!["orders".into(), "users".into()], stats, ..Default::default() };
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects) });
    h.keys("jjj"); // Tables, orders, users
    h.key(KeyCode::Enter);
    assert!(h.app.tab().is_table());
    table_page(h);
}

/// Answer the active table tab's run with a first page of 500 rows and more after it, nothing
/// held.
fn table_page(h: &mut Harness) {
    let id = h.app.tab().exec.query_id;
    let index = h.app.tabs.active_index();
    let columns = Some(vec![meta("id", "int8", true, false)]);
    h.tab_db(index, DbEvent::Released { id });
    h.tab_db(index, DbEvent::Page { id, columns, rows: page(0, 500), more: true, elapsed: SEC / 100 });
}

/// A table tab's rows come from the explorer's estimate (nothing is counted or asked for it),
/// marked `~` in its query bar, with thousands separators (shortened where narrow).
#[test]
fn a_table_tab_shows_its_pages_from_the_estimate() {
    let mut h = Harness::connected(Lang::En);
    h.app.detail.visible = false;
    users_table(&mut h, Some(1_234_567));
    let title = bar_line(&mut h, 160, 45);
    assert!(title.contains("1–500 of ~1,234,567 rows"), "{title}");
    assert!(counts(&h.sent()).is_empty(), "nothing counted");
    // At 80 columns too, shorter.
    let title = bar_line(&mut h, 80, 24);
    assert!(title.contains("~1.2M rows"), "{title}");
}

/// No estimate (never analyzed), an estimate of no rows, or one below the rows already
/// fetched: how many rows there are is not known, and the query bar says the rows read and
/// more.
#[test]
fn an_unknown_or_stale_estimate_shows_no_pages_and_the_count_key() {
    for rows in [None, Some(0), Some(300)] {
        let mut h = Harness::connected(Lang::En);
        h.app.detail.visible = false;
        users_table(&mut h, rows);
        let title = bar_line(&mut h, 160, 45);
        assert!(title.contains("1–500 of 500+ rows \u{00b7} # count"), "{rows:?}: {title}");
        assert!(!title.contains('~'), "{rows:?}: {title}");
    }
}

/// A console's result has no estimate: `?` and the count key; once counted the title shows
/// the exact pages of that result. Running the statement again drops the count with the
/// result it was of.
#[test]
fn a_count_gives_the_exact_pages_until_the_statement_runs_again() {
    let mut h = Harness::connected(Lang::En);
    h.app.detail.visible = false;
    let id = first_page_released(&mut h, 500);
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("(page 1 / ? · # count · next page re-runs) ›"), "{title}");
    // At 80 columns the hint goes first.
    let title = results_title(&mut h, 80, 24);
    assert!(!title.contains("count"), "{title}");
    h.sent();
    h.key(KeyCode::Tab);
    h.keys("#");
    assert_eq!(counts(&h.sent()).len(), 1);
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("(page 1 / ? · counting… · next page re-runs)"), "no hint while it counts: {title}");
    h.tab_db(0, DbEvent::Counted { id, result: Ok(1_206_500), snapshot: false });
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("(page 1 / 2,413 · next page re-runs · 1,206,500 rows now)"), "{title}");
    // Run again: a new result, not counted.
    h.ctrl('e');
    let rid = h.app.tab().exec.query_id;
    assert_ne!(rid, id);
    let columns = Some(vec![meta("id", "int8", true, false)]);
    h.tab_db(0, DbEvent::Released { id: rid });
    h.tab_db(0, DbEvent::Page { id: rid, columns, rows: page(0, 500), more: true, elapsed: SEC / 100 });
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("(page 1 / ? · # count · next page re-runs) ›"), "{title}");
    // A late answer for the old result changes nothing.
    h.tab_db(0, DbEvent::Counted { id, result: Ok(9), snapshot: false });
    assert!(results_title(&mut h, 160, 45).contains("(page 1 / ? · # count"));
}

/// The hint names the key the count is bound to, remapping included.
#[test]
fn the_count_hint_follows_the_key_map() {
    let mut cfg = datarig_core::config::parse("[keymap.grid]\n\"#\" = \"none\"\n\"C\" = \"results.count\"\n")
        .unwrap_or_else(|e| panic!("{e:?}"));
    cfg.connections = test_db_config().connections;
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    h.app.detail.visible = false;
    first_page_released(&mut h, 500);
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("(page 1 / ? · C count · next page re-runs) ›"), "{title}");
    // Korean words it in its own catalog, with the same key.
    let mut h = Harness::with_config(&cfg, Lang::Ko);
    h.db(DbEvent::Connected);
    h.app.detail.visible = false;
    first_page_released(&mut h, 500);
    let ko = datarig_i18n::I18n::new(Lang::Ko);
    let hint = ko.msg(&datarig_i18n::Msg::ResultsTitlePageCount { page: "1".into(), key: "C".into() }).to_string();
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains(&format!("({hint} · ")), "{title}");
}

/// `Ctrl+A` selects the page shown, not the rows of the pages before it.
#[test]
fn ctrl_a_selects_the_page_shown() {
    let mut h = Harness::connected(Lang::En);
    let clip = FakeClipboard::attach(&mut h, false, &[]);
    let id = first_page(&mut h, 500, true);
    h.key(KeyCode::Tab);
    h.keys("n");
    h.tab_db(0, DbEvent::Page { id, columns: None, rows: page(500, 500), more: true, elapsed: SEC / 100 });
    assert_eq!(first_shown(&h).as_deref(), Some("500"));
    h.ctrl('a');
    let g = &h.app.tab().grid;
    assert_eq!((g.anchor, g.row, g.col), (Some((999, 0)), 500, 0));
    h.keys("y");
    let text = clip.last().unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!((lines.len(), lines[0], lines[1], lines[500]), (501, "id", "500", "999"), "a header, then the page");
}

/// The estimate is of every row of the table: filtered rows have no pages from it (how many
/// match is not known), sorted ones keep them, and they come back with the filter cleared.
#[test]
fn a_filtered_table_tab_has_no_estimate() {
    let mut h = Harness::connected(Lang::En);
    h.app.detail.visible = false;
    users_table(&mut h, Some(1_234_567));
    assert!(bar_line(&mut h, 160, 45).contains("of ~1,234,567 rows"));
    h.command("where id > 10");
    table_page(&mut h);
    let title = bar_line(&mut h, 160, 45);
    assert!(title.contains("of 500+ rows \u{00b7} # count") && !title.contains('~'), "{title}");
    h.command("filter clear");
    table_page(&mut h);
    assert!(bar_line(&mut h, 160, 45).contains("of ~1,234,567 rows"));
    h.command("orderby id DESC");
    table_page(&mut h);
    assert!(bar_line(&mut h, 160, 45).contains("of ~1,234,567 rows"), "the order changes no count");
    // The hidden editor's text is not what the run key runs on a table tab.
    h.app.tab_mut().editor = Editor::new(r#"SELECT * FROM "shop"."users" WHERE id > 10"#);
    h.sent();
    h.ctrl('e');
    let sent = h.sent();
    assert!(
        sent.iter().any(|c| matches!(c, DbCommand::Execute { statements, .. }
            if statements == &[r#"SELECT * FROM "shop"."users" ORDER BY "id" DESC"#.to_string()])),
        "{sent:?}"
    );
}

/// A table of the same name in another schema lends its estimate to nothing: `shop.users` has
/// none, `analytics.users` has one.
#[test]
fn the_estimate_is_of_the_tabs_own_schema() {
    use datarig_core::driver::SchemaObjects;
    use datarig_core::driver::structure::RelationStats;
    let mut h = Harness::connected(Lang::En);
    h.app.detail.visible = false;
    h.key(KeyCode::BackTab);
    h.goto("analytics");
    h.key(KeyCode::Char('l'));
    let stats = [("users".to_string(), RelationStats { rows: Some(1_234_567), bytes: Some(8_192) })].into();
    let objects = SchemaObjects { tables: vec!["users".into()], stats, ..Default::default() };
    h.db(DbEvent::Objects { schema: "analytics".into(), result: Ok(objects) });
    h.goto("shop");
    h.key(KeyCode::Char('l'));
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok((vec!["users".into()], Vec::new()).into()) });
    h.goto("users");
    h.key(KeyCode::Enter);
    assert_eq!(h.app.tab().doc.table.as_ref().map(|t| t.label()).as_deref(), Some("shop.users"));
    table_page(&mut h);
    let title = bar_line(&mut h, 160, 45);
    assert!(title.contains("of 500+ rows \u{00b7} # count") && !title.contains('~'), "{title}");
}

/// The count key's hint is the first thing a narrow title drops: beside the inspector the row
/// range stays whole and the page label goes back to its form without the hint.
#[test]
fn a_narrow_title_drops_the_count_hint_before_the_row_range() {
    let mut h = Harness::connected(Lang::En);
    first_page_released(&mut h, 500);
    let title = results_title(&mut h, 160, 45);
    assert!(title.contains("Results · rows 1–500 ─"), "{title}");
    assert!(title.contains("(page 1 / ? · next page re-runs) ›") && !title.contains("count"), "{title}");
    // With the room for it, the hint is there.
    h.app.detail.visible = false;
    assert!(results_title(&mut h, 160, 45).contains("(page 1 / ? · # count · next page re-runs) ›"));
}

/// The copy of the rows fetched says the server has more only while it has: the menu opened
/// while the next page is on its way, the page that ends the result takes the words away
/// together with the label's count.
#[test]
fn the_more_on_the_server_hint_follows_the_last_page() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('e');
    h.sent();
    let cols = vec![meta("id", "int8", true, false)];
    h.db(DbEvent::TxOpen(true));
    h.db(DbEvent::Page { id: 1, columns: Some(cols), rows: page(0, 500), more: true, elapsed: SEC / 100 });
    h.key(KeyCode::Tab);
    h.keys("n");
    assert!(matches!(&h.sent()[..], [DbCommand::FetchMore { id: 1 }]));
    h.screen(160, 45);
    let (x, y) = (h.app.tab().grid.hit_cols[0].0 + 2, h.app.tab().grid.data_y);
    h.mouse(MouseEventKind::Down(MouseButton::Right), x, y);
    let screen = h.screen(160, 45);
    assert!(screen.contains("Copy 500 fetched rows ▸") && screen.contains("more on the server"), "{screen}");
    h.db(DbEvent::Page { id: 1, columns: None, rows: page(500, 10), more: false, elapsed: SEC / 100 });
    let screen = h.screen(160, 45);
    assert!(h.menu_labels().iter().any(|l| l == "Copy all fetched rows ▸"), "{:?}", h.menu_labels());
    assert!(!screen.contains("more on the server"), "{screen}");
}

/// The other way: the menu opened on a complete result, a run already sent answers with a
/// first page that has more; the copy of the rows fetched gains its count and the words.
#[test]
fn the_more_on_the_server_hint_comes_with_a_partial_result() {
    let mut h = Harness::connected(Lang::En);
    h.ctrl('e');
    h.sent();
    let cols = vec![meta("id", "int8", true, false)];
    h.db(DbEvent::Page { id: 1, columns: Some(cols.clone()), rows: page(0, 10), more: false, elapsed: SEC / 100 });
    h.key(KeyCode::Tab);
    h.key(KeyCode::BackTab);
    h.ctrl('e');
    let id = h.app.tab().exec.query_id;
    h.key(KeyCode::Tab);
    h.screen(160, 45);
    let (x, y) = (h.app.tab().grid.hit_cols[0].0 + 2, h.app.tab().grid.data_y);
    h.mouse(MouseEventKind::Down(MouseButton::Right), x, y);
    assert!(h.menu_labels().iter().any(|l| l == "Copy all fetched rows ▸"), "{:?}", h.menu_labels());
    assert!(!h.screen(160, 45).contains("more on the server"));
    h.db(DbEvent::TxOpen(true));
    h.db(DbEvent::Page { id, columns: Some(cols), rows: page(0, 500), more: true, elapsed: SEC / 100 });
    let screen = h.screen(160, 45);
    assert!(h.app.overlays.menu().is_some(), "the menu stays open:\n{screen}");
    assert!(h.menu_labels().iter().any(|l| l == "Copy 500 fetched rows ▸"), "{:?}", h.menu_labels());
    assert!(screen.contains("more on the server"), "{screen}");
}

/// A harness whose results are held (`paging = "hold"`), with `sql` sent; its run's id.
fn held_run(sql: &str) -> (Harness, u64) {
    let mut cfg = test_db_config();
    cfg.connections[0].policy = Some("browse".into());
    cfg.policies.insert("browse", Policy { paging: PagingMode::Hold, ..Policy::default() });
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    h.app.tab_mut().editor = Editor::new(sql);
    h.ctrl('e');
    if h.app.overlays.run_confirm().is_some() {
        h.keys("y");
    }
    let id = h.app.tab().exec.query_id;
    (h, id)
}

fn notes(h: &Harness) -> Vec<String> {
    h.app.tab().exec.run.notes.iter().map(|n| n.render(&h.app.i18n).to_string()).collect()
}

const INSERT: &str = "INSERT INTO shop.users (email) SELECT 'x' FROM generate_series(1, 1200) RETURNING id";

/// The rows of the run's last statement as the driver sends them when it reads it to its end.
fn step(id: u64, from: usize, n: usize, more: bool) -> DbEvent {
    let columns = (from == 0).then(|| vec![meta("id", "int8", true, false)]);
    DbEvent::StepRows { id, index: 0, columns, rows: page(from, n), more }
}

/// A statement that changes rows is read to its end under `paging = "hold"`: while it is, the
/// status line says how many rows came and that nothing is committed; then its rows show, all
/// there, with nothing held.
#[test]
fn a_held_write_says_it_is_not_committed_until_its_end() {
    let (mut h, id) = held_run(INSERT);
    h.tab_db(0, step(id, 0, 500, true));
    h.tab_db(0, step(id, 500, 500, true));
    let status = h.status(200, 45);
    assert!(status.contains("1,000 rows so far, its changes are not committed yet"), "{status}");
    h.tab_db(0, step(id, 1000, 200, false));
    h.tab_db(0, DbEvent::Done { id, outcome: Outcome::Affected(1200), elapsed: SEC });
    let status = h.status(200, 45);
    assert!(status.contains("1,200 rows affected"), "{status}");
    let t = h.app.tab();
    let Results::Rows(rs) = &t.results else { panic!("no rows shown") };
    assert_eq!((rs.rows.len(), rs.more, rs.cut), (1200, false, false));
    assert_eq!((t.exec.paging, t.exec.uncommitted), (Paging::None, None));
    // The connection lost later took nothing of it.
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    assert!(!notes(&h).iter().any(|n| n.contains("not committed")), "{:?}", notes(&h));
}

/// Cancelled while it is read, it was rolled back: said, and the rows it had sent go.
#[test]
fn a_cancelled_held_write_says_it_was_rolled_back() {
    let (mut h, id) = held_run(INSERT);
    h.tab_db(0, step(id, 0, 500, true));
    h.ctrl('c');
    h.tab_db(0, DbEvent::Failed { id, error: DbError::Cancelled, cancelled: true });
    let status = h.status(200, 45);
    assert!(status.contains("the statement was rolled back, none of its changes are saved"), "{status}");
    assert!(h.app.tab().exec.steps.is_empty() && !matches!(h.app.tab().results, Results::Rows(_)));
    // Stopped by another session: who did it, and the same in Messages.
    let (mut h, id) = held_run(INSERT);
    h.tab_db(0, step(id, 0, 500, true));
    h.tab_db(0, DbEvent::Failed { id, error: DbError::Cancelled, cancelled: true });
    let status = h.status(200, 45);
    assert!(status.contains("another session"), "{status}");
    assert!(notes(&h).iter().any(|n| n.contains("was rolled back")), "{:?}", notes(&h));
}

/// The connection lost while it is read: not committed. Lost during the `COMMIT` itself: not
/// known, and never told as rolled back.
#[test]
fn a_held_write_whose_connection_is_lost() {
    for error in [DbError::Closed, DbError::Server("FATAL: terminating connection".into())] {
        let (mut h, id) = held_run(INSERT);
        h.tab_db(0, step(id, 0, 500, true));
        h.tab_db(0, DbEvent::Failed { id, error, cancelled: false });
        h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
        let status = h.status(200, 45);
        assert!(status.contains("changes were not committed: the server rolls them back"), "{status}");
        assert!(notes(&h).iter().any(|n| n.contains("connection was lost")), "{:?}", notes(&h));
    }
    let (mut h, id) = held_run(INSERT);
    h.tab_db(0, step(id, 0, 500, false));
    h.tab_db(0, DbEvent::Failed { id, error: DbError::CommitUnknown, cancelled: false });
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    let status = h.status(200, 45);
    assert!(status.contains("Not known if it was committed, check the data"), "{status}");
    let said = notes(&h).join("\n");
    assert!(!said.contains("rolls") && !said.contains("rolled") && !said.contains("not committed"), "{said}");
    // A failure of the statement's own, and the connection lost later: nothing of it is open.
    let (mut h, id) = held_run(INSERT);
    h.tab_db(0, step(id, 0, 500, true));
    h.tab_db(0, DbEvent::Failed { id, error: DbError::Server("ERROR: division by zero".into()), cancelled: false });
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    assert!(!notes(&h).iter().any(|n| n.contains("not committed")), "{:?}", notes(&h));
}

/// Answer the run `id` with a first page that is held.
fn held_page(h: &mut Harness, id: u64) {
    h.tab_db(0, DbEvent::TxOpen(true));
    let columns = Some(vec![meta("id", "int8", true, false)]);
    h.tab_db(0, DbEvent::Page { id, columns, rows: page(0, 500), more: true, elapsed: SEC });
}

/// A held `SELECT` says that a function it calls may change rows only where the app cannot rule
/// it out: not for a built-in, nor for a function the catalogue has as one that only reads.
#[test]
fn a_held_select_warns_only_of_a_function_that_may_write() {
    let mut keys = datarig_core::driver::KeyCatalog::default();
    keys.add_function("app", "reads", true);
    keys.add_function("app", "writes", false);
    keys.add_function("app", "mixed", true);
    keys.add_function("other", "mixed", false);
    for (sql, warns) in [
        ("SELECT id FROM shop.users", None),
        ("SELECT lower(email), random(), nextval('s') FROM shop.users", None),
        ("SELECT app.reads(id), reads(id) FROM shop.users", None),
        ("SELECT app.mixed(id) FROM shop.users", None),
        ("SELECT reads(id), writes(id) FROM shop.users", Some("writes may change rows")),
        ("SELECT mixed(id) FROM shop.users", Some("mixed may change rows")),
        ("SELECT app.new_one(id) FROM shop.users", Some("app.new_one may change rows")),
        ("SELECT id FROM shop.users FOR UPDATE", None),
    ] {
        let (mut h, id) = held_run(sql);
        h.meta_db("local-pg", DbEvent::Keys(Ok(keys.clone())));
        held_page(&mut h, id);
        let status = h.status(300, 45);
        assert_eq!(status.contains("may change rows"), warns.is_some(), "{sql}: {status}");
        assert!(warns.is_none_or(|w| status.contains(w)), "{sql}: {status}");
        h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
        let lost = notes(&h).iter().any(|n| n.contains("was not committed"));
        assert_eq!(lost, warns.is_some(), "{sql}: {:?}", notes(&h));
    }
}

/// Once such a result was read to its end, or closed, nothing of it is uncommitted.
#[test]
fn a_held_select_that_ended_loses_nothing() {
    let (mut h, id) = held_run("SELECT app.f(id) FROM shop.users");
    held_page(&mut h, id);
    h.advance(31 * SEC);
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    assert!(!notes(&h).iter().any(|n| n.contains("was not committed")), "{:?}", notes(&h));
    let (mut h, id) = held_run("SELECT app.f(id) FROM shop.users");
    held_page(&mut h, id);
    h.tab_db(0, DbEvent::Page { id, columns: None, rows: page(500, 10), more: false, elapsed: SEC });
    h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
    assert!(!notes(&h).iter().any(|n| n.contains("was not committed")), "{:?}", notes(&h));
}
