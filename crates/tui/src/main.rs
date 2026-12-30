//! `datarig` binary: parses the command line, owns the terminal and runs the event loop.

mod bench;
mod cli;
mod term;

use cli::{Cli, HELP, parse_args};
use datarig_core::config;
use datarig_core::fault::ErrorLog;
use datarig_core::secret::{DeletionLog, FileStore, STORE_ENV, StoreKind};
use datarig_tui::app::effects::Effect;
use datarig_tui::app::{App, Startup};
use datarig_tui::external::{self, Edited, Handover};
use datarig_tui::input::burst::{burst, take_burst};
use datarig_tui::screens;
use datarig_tui::terminal::{Cursor, cursor_shape};
use futures::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::event::{Event, EventStream};
use ratatui::crossterm::terminal::{Clear, ClearType};
use std::io::{self, IsTerminal, Stdout, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Instant;

fn main() -> ExitCode {
    let stats = bench::Stats::from_env();
    let (cli_path, profile) = match parse_args(std::env::args().skip(1)) {
        Ok(Cli::Run { config, profile }) => (config, profile),
        Ok(Cli::Help) => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Ok(Cli::Version) => {
            println!("datarig {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    // Before anything else: which password store this process may touch.
    let store = match StoreKind::from_env(std::env::var(STORE_ENV).ok().as_deref()) {
        Ok(kind) => kind,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    log::debug!("secret store: {}", store.as_str());
    let (cfg, cfg_err) = config::load(cli_path);
    let lang = datarig_i18n::detect_lang(&cfg.language, |k| std::env::var(k).ok());
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    // Every thread's panic comes here (the hook is process-wide): the terminal is restored
    // before the message is printed. The exceptions are panics that are caught: the classifier's
    // parse thread, whose panic only makes the statement unreadable (it asks, or a read-only
    // policy refuses it), and a driver's session task (`panics::caught`), whose panic is reported
    // as a failed or lost connection; the app goes on, so the screen stays as it is and nothing
    // is printed over it (a driver's message could quote a password).
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some(datarig_core::sql::risk::THREAD) || datarig_core::panics::caught_here()
        {
            return;
        }
        term::restore_terminal();
        default_hook(info);
    }));
    let mut commits = Vec::new();
    let result = rt.block_on(async {
        let mut app = App::new(&cfg, cfg_err, lang);
        // The folder datarig was started from, read once: the file pickers of the profile form
        // start there. One that cannot be read is left out.
        app.set_launch_dir(std::env::current_dir().ok());
        let paths = datarig_core::paths::Paths::from_env();
        let log = Arc::new(DeletionLog::new(paths.secrets_log()));
        let secrets_file = cfg.path.as_deref().map(FileStore::next_to);
        // What a datarig killed while it saved left beside these files. On its own: a folder may be on a
        // network that does not answer, and the start does not wait for it.
        let written = [cfg.path.clone(), secrets_file.clone(), paths.update_file(), paths.scripts_index()];
        let clean = move || written.iter().flatten().for_each(|f| datarig_core::fsutil::remove_leftovers(f));
        let _ = std::thread::Builder::new().name("leftovers".into()).spawn(clean);
        // The offer to stop the keychain prompts after updates times the OS keychain's calls.
        app.set_keychain_host(datarig_core::secret::offer::Host::current(env!("CARGO_PKG_VERSION")));
        app.set_secret_stores(store.open_stores(secrets_file, log, cfg.prefs.keychain_access));
        app.set_paths(paths);
        // Whether the icons show is asked once, in a terminal only.
        app.set_ask_icons(std::io::stdout().is_terminal());
        app.set_clipboard(datarig_tui::clipboard::system());
        // SSH tunnels.
        app.set_tunnels(Arc::new(datarig_tui::app::tunnel::SshTunnels));
        // The terminal first: keychain access may wait on an OS permission dialog, and the
        // user must see why. `start` never blocks on the keychain (the password move runs in
        // the background behind a notice; a direct connection waits for the first frame).
        // Restores the terminal however this block ends (also a setup that fails part way).
        let _restore = term::guard();
        // The background decides the variant of a theme family; asked before the terminal is set
        // up and the event stream reads stdin.
        app.set_color_depth(datarig_tui::theme::ColorDepth::from_env());
        app.set_background(term::background());
        let (mut terminal, enhanced) = term::setup_terminal()?;
        app.set_keyboard_enhanced(enhanced);
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        app.start(tx, profile.map_or(Startup::Normal, Startup::Profile));
        let ended = run(&mut terminal, &mut app, rx, stats, enhanced).await;
        commits = std::mem::take(&mut app.waiting_commits);
        ended
    });
    // Do not wait for in-flight DB tasks (e.g. a running slow query) on exit.
    rt.shutdown_background();
    // The terminal is restored and the app gone, its sessions with it. SQLite rolls back in this
    // process: it gets the time for that.
    datarig_tui::drivers::wait_closed(
        datarig_tui::app::QUIT_GRACE,
        &ErrorLog::new(datarig_core::paths::Paths::from_env().errors_log(), Default::default()),
        &commits,
    );
    match result {
        Ok((mut parting, lang)) => {
            parting.extend(datarig_tui::app::file_gone::parting_words(&datarig_i18n::I18n::new(lang)));
            // The terminal may be gone (it hung up).
            for line in parting {
                let _ = writeln!(io::stderr(), "{line}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

async fn run(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    mut rx: tokio::sync::mpsc::UnboundedReceiver<datarig_tui::app::AppEvent>,
    mut stats: Option<bench::Stats>,
    enhanced: bool,
) -> io::Result<(Vec<String>, datarig_i18n::Lang)> {
    let mut events = EventStream::new();
    let mut signals = Signals::new()?;
    let mut cursor = Cursor::default();
    let mut first_frame = true;
    // A frame is drawn after anything that may change the screen; a mouse move (reported
    // with every motion) changes nothing unless it selects another item of a menu or the help.
    let mut redraw = true;
    // An input event read while pointer motions were drawn together, handled next.
    let mut pending = None;
    while !app.quit {
        if redraw {
            // A block in Normal and Visual, a bar in Insert and text inputs (unless
            // `editor.cursor_shape = off`).
            cursor.apply(&mut io::stdout(), cursor_shape(app))?;
            // OSC 52 copies go to the terminal between frames.
            let out = app.take_terminal_output();
            if !out.is_empty() {
                let mut stdout = io::stdout();
                for s in out {
                    stdout.write_all(s.as_bytes())?;
                }
                stdout.flush()?;
            }
            terminal.draw(|f| screens::draw(f, app))?;
            if let Some(s) = stats.as_mut() {
                s.drawn();
            }
            if first_frame {
                first_frame = false;
                app.first_frame_drawn();
                continue;
            }
        }
        if let Some(s) = stats.as_mut() {
            s.woke();
        }
        if wait(app, &mut events, &mut rx, &mut signals, &mut pending).await? {
            break;
        }
        redraw = !app.take_idle_event();
        if let Some(effect) = app.take_effect() {
            // Stopped first, so it reads none of the keys meant for the editor or the shell; a
            // new one starts after. (Keys read together with the one that asked for this, a
            // fast paste or typing ahead, are delivered after it.)
            drop(events);
            if let Err(e) = handover(app, effect, enhanced, &mut signals).await {
                // The terminal is gone (it hung up while the editor ran): write what can be
                // written, the editor's text included, as on SIGHUP.
                app.quit_on_signal();
                return Err(e);
            }
            events = EventStream::new();
            // Everything is drawn again, the cursor's shape included: on a cleared screen, by
            // a terminal whose last frame is blank (`Terminal::clear` would ask the terminal
            // where its cursor is, an answer the event stream may take).
            ratatui::crossterm::execute!(io::stdout(), Clear(ClearType::All))?;
            *terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
            cursor = Cursor::default();
            redraw = true;
        }
    }
    if let Some(s) = stats.as_mut() {
        s.write();
    }
    Ok((std::mem::take(&mut app.parting), app.i18n.lang))
}

/// Wait for the next input event, background event or timer deadline ([`App::next_tick`]) and
/// hand it to the app. `true` when the input stream ended.
async fn wait(
    app: &mut App,
    events: &mut EventStream,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<datarig_tui::app::AppEvent>,
    signals: &mut Signals,
    pending: &mut Option<Event>,
) -> io::Result<bool> {
    if let Some(ev) = pending.take() {
        return input(app, events, ev, pending).await;
    }
    let deadline = app.next_tick(Instant::now());
    let timer = async {
        match deadline {
            Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        ev = events.next() => match ev {
            Some(Ok(ev)) => return input(app, events, ev, pending).await,
            Some(Err(e)) => return Err(e),
            None => return Ok(true),
        },
        Some(ev) = rx.recv() => {
            app.on_app_event(ev);
            while let Ok(ev) = rx.try_recv() {
                app.on_app_event(ev);
            }
        }
        _ = timer => app.on_tick(Instant::now()),
        // Asked to end from outside: quit like `:qa!` after writing what can be written; the
        // loop ends and the terminal is restored on the way out, as on a normal quit.
        _ = signals.recv() => app.quit_on_signal(),
    }
    Ok(false)
}

/// Hand input event `ev` to the app. A pointer motion (a drag, or a move without a button)
/// takes the motions already read after it along: one frame shows where the pointer is now,
/// not each place it went through (a terminal over SSH sends them in bursts); a wheel event
/// takes the wheel events of its kind already read after it along (a trackpad swipe), so the
/// view moves by all of them in one frame (`input::burst::take_burst`). The first other event
/// read is kept in `pending` for the next turn. `true` when the input stream ended.
/// (The stream is asked with this task's own waker: one asked with another waker that answers
/// "not yet" would leave its wake-up to that waker and never wake the loop.)
async fn input(app: &mut App, events: &mut EventStream, ev: Event, pending: &mut Option<Event>) -> io::Result<bool> {
    let kind = burst(&ev);
    app.handle_event(ev);
    let Some(kind) = kind else { return Ok(false) };
    let mut changed = !app.take_idle_event();
    let waker = std::future::poll_fn(|cx| Poll::Ready(cx.waker().clone())).await;
    let mut cx = Context::from_waker(&waker);
    let mut end = None;
    let next = || match events.poll_next_unpin(&mut cx) {
        Poll::Ready(Some(Ok(ev))) => Some(ev),
        Poll::Ready(Some(Err(e))) => {
            end = Some(Err(e));
            None
        }
        Poll::Ready(None) => {
            end = Some(Ok(true));
            None
        }
        Poll::Pending => None,
    };
    *pending = take_burst(kind, next, |ev| {
        app.handle_event(ev);
        changed |= !app.take_idle_event();
    });
    if let Some(end) = end {
        return end;
    }
    app.set_idle_event(!changed);
    Ok(false)
}

/// Do `effect` with the terminal handed over: the external editor or a suspend. The app hears
/// what came of it. `Err` only when the terminal could not be taken back.
async fn handover(app: &mut App, effect: Effect, enhanced: bool, signals: &mut Signals) -> io::Result<()> {
    match effect {
        Effect::Edit { text, dir } => {
            let (edited, reclaimed) = match external::editor_command(|k: &str| std::env::var_os(k)) {
                Ok(cmd) => external::edit(dir.as_deref(), &text, &cmd, &mut Term { enhanced }),
                Err(f) => (Edited::Failed(f), Ok(())),
            };
            // Ctrl+C or Ctrl+\ in the editor reached this process too: they were the editor's.
            signals.drop_interrupts().await;
            app.external_edit_done(edited);
            reclaimed?;
        }
        #[cfg(unix)]
        Effect::Suspend => {
            term::release()?;
            let stopped = term::stop();
            term::reclaim(enhanced)?;
            if let Err(e) = stopped {
                app.suspend_failed(e.to_string());
            }
        }
        // The app never asks for it where it cannot be done.
        #[cfg(not(unix))]
        Effect::Suspend => {}
    }
    Ok(())
}

/// How long after the external editor SIGINT and SIGQUIT still count as its own.
#[cfg(unix)]
const INTERRUPT_GRACE: std::time::Duration = std::time::Duration::from_millis(50);

/// The binary's terminal, handed to the external editor and taken back.
struct Term {
    enhanced: bool,
}

impl Handover for Term {
    fn release(&mut self) -> io::Result<()> {
        term::release()
    }

    fn reclaim(&mut self) -> io::Result<()> {
        term::reclaim(self.enhanced)
    }
}

/// The signals that end the process (Unix): SIGTERM, SIGHUP (the terminal went away), SIGINT
/// (sent from outside: in raw mode Ctrl+C is a key) and SIGQUIT. Once caught they no longer
/// kill the process on the spot, so the terminal is restored and the workspace written first.
/// While the external editor runs, the terminal is not in raw mode: its Ctrl+C and Ctrl+\
/// send SIGINT and SIGQUIT to this process as well, and those are dropped
/// ([`Signals::drop_interrupts`]); SIGTERM and SIGHUP still end the program once the editor
/// has ended.
struct Signals {
    #[cfg(unix)]
    end: Vec<tokio::signal::unix::Signal>,
    #[cfg(unix)]
    interrupt: Vec<tokio::signal::unix::Signal>,
}

impl Signals {
    fn new() -> io::Result<Self> {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let open = |kinds: [SignalKind; 2]| kinds.into_iter().map(signal).collect::<io::Result<Vec<_>>>();
            Ok(Self {
                end: open([SignalKind::terminate(), SignalKind::hangup()])?,
                interrupt: open([SignalKind::interrupt(), SignalKind::quit()])?,
            })
        }
        #[cfg(not(unix))]
        Ok(Self {})
    }

    /// The next of them.
    async fn recv(&mut self) {
        #[cfg(unix)]
        {
            let each = self.end.iter_mut().chain(self.interrupt.iter_mut()).map(|s| Box::pin(s.recv()));
            futures::future::select_all(each).await;
        }
        #[cfg(not(unix))]
        std::future::pending::<()>().await
    }

    /// Forget the SIGINT and SIGQUIT received so far. One that came just before may still be
    /// on its way from the signal handler to its stream, so they are taken for a short while.
    async fn drop_interrupts(&mut self) {
        #[cfg(unix)]
        {
            let until = tokio::time::Instant::now() + INTERRUPT_GRACE;
            loop {
                let each = self.interrupt.iter_mut().map(|s| Box::pin(s.recv()));
                if tokio::time::timeout_at(until, futures::future::select_all(each)).await.is_err() {
                    break;
                }
            }
        }
    }
}
