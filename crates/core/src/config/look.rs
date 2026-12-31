//! Looks at the config file right before something opens, and says whether it still may ([`super::now`]).
//!
//! **One thread reads**, the [`Looker`]'s own. Those who ask while it reads are answered together by the
//! next reading, never by one that had begun before they asked. So a folder on a network that does not
//! answer holds one thread, and nobody who asked waits longer than [`ANSWER`]. After that the file counts
//! as one that cannot be read for [`QUIET`], and nobody waits meanwhile.
//!
//! **The app's own saves are no change of others.** The app says what the file is known to have
//! ([`Known`]), and holds that while it saves. A look that met a save reads again.

use super::ConfigError;
use super::now::{Change, Here, Password, PasswordNow, Verdict, View, judge, judge_with, password};
use super::take::{Offer, offer};
use crate::fault::{Fault, FaultKind};
use crate::fsutil;
use crate::policy::Policies;
use crate::profile::ConnectionConfig;
use crate::profile::session::SessionPreset;
use crate::profile::tunnel::TunnelPreset;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// How long an answer is waited for.
pub const ANSWER: Duration = Duration::from_secs(5);
/// How long nobody waits any more after there was no answer.
pub const QUIET: Duration = Duration::from_secs(30);
/// How often a look starts again because the app saved meanwhile.
const TRIES: usize = 5;

/// Why something does not open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The file is stricter, or says something else.
    Changed(Change),
    /// Something new in the file concerns it and is not known to this version.
    Unknown(Change),
    /// The connection is not in the file any more.
    Gone,
    /// The file is not there any more.
    Missing,
    /// The file is empty, and was not.
    Emptied,
    /// It cannot be read now.
    Unreadable(Fault),
    /// There was no answer in time.
    NoAnswer,
    /// It is read, but is not a config file of this version.
    Broken(Box<ConfigError>),
    /// Only its password is another one there. Not said by a look: it is for the app to refuse a login by it.
    Password,
}

/// What is asked for.
pub struct Ask {
    pub connection: ConnectionConfig,
    pub policies: Policies,
    pub tunnels: Vec<TunnelPreset>,
    pub sessions: Vec<SessionPreset>,
    pub lock_wait: Option<Duration>,
    pub idle_disconnect: Option<Duration>,
    /// The connection is one of a form: only what it takes from elsewhere in the file is compared, not
    /// what the user is writing.
    pub form: bool,
    /// When the file says something else: whether it can be taken over is asked for too.
    pub offer: bool,
}

/// What a look says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub answer: Answer,
    /// The password in the file is another one. It may open all the same.
    pub password: Option<Password>,
    /// What the user can be offered, when it was refused or the password is another one.
    pub offer: Option<Box<Offer>>,
}

impl From<Refused> for Reply {
    fn from(refused: Refused) -> Self {
        Self { answer: Err(refused), password: None, offer: None }
    }
}

impl Ask {
    fn here(&self) -> Here<'_> {
        Here {
            connection: &self.connection,
            policies: &self.policies,
            tunnels: &self.tunnels,
            sessions: &self.sessions,
            lock_wait: self.lock_wait,
            idle_disconnect: self.idle_disconnect,
        }
    }
}

/// It may open. With a change: the file allows more than this process goes by.
pub type Answer = Result<Option<Change>, Refused>;

/// The file's text as the app knows it (`None`: there was no file). Held by the app while it saves.
#[derive(Clone, Default)]
pub struct Known(Arc<Mutex<Arc<Option<String>>>>);

impl Known {
    pub fn hold(&self) -> MutexGuard<'_, Arc<Option<String>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn now(&self) -> Arc<Option<String>> {
        self.hold().clone()
    }
}

struct Request {
    ask: Ask,
    answer: oneshot::Sender<Reply>,
}

/// See the module's docs.
#[derive(Clone)]
pub struct Looker {
    ask: mpsc::Sender<Request>,
    /// Nobody waits before then.
    quiet: Arc<Mutex<Option<Instant>>>,
}

impl Looker {
    /// Looks at the file at `path`. The thread ends with the last clone. `None`: it did not start.
    pub fn start(path: PathBuf, known: Known) -> io::Result<Self> {
        let (ask, asked) = mpsc::channel::<Request>();
        let quiet = Arc::new(Mutex::new(None));
        let answered = quiet.clone();
        std::thread::Builder::new().name("config-look".into()).spawn(move || {
            let mut reader = Reader::new(path, known);
            while let Ok(first) = asked.recv() {
                let all: Vec<Request> = std::iter::once(first).chain(asked.try_iter()).collect();
                let asks: Vec<&Ask> = all.iter().map(|r| &r.ask).collect();
                let answers = reader.answer(&asks);
                *answered.lock().unwrap_or_else(PoisonError::into_inner) = None;
                for (r, a) in all.into_iter().zip(answers) {
                    let _ = r.answer.send(a);
                }
            }
        })?;
        Ok(Self { ask, quiet })
    }

    pub async fn look(&self, ask: Ask) -> Reply {
        match self.look_for(ask, ANSWER).await {
            Ok(reply) => reply,
            Err(refused) => refused.into(),
        }
    }

    async fn look_for(&self, ask: Ask, limit: Duration) -> Result<Reply, Refused> {
        let quiet = || self.quiet.lock().unwrap_or_else(PoisonError::into_inner);
        let (answer, answered) = oneshot::channel();
        // Also while nobody waits: its answer ends that.
        let sent = self.ask.send(Request { ask, answer });
        if sent.is_err() || quiet().is_some_and(|until| Instant::now() < until) {
            return Err(Refused::NoAnswer);
        }
        match tokio::time::timeout(limit, answered).await {
            Ok(Ok(reply)) => Ok(reply),
            // The thread is gone: a bug, and never a yes.
            Ok(Err(_)) => Err(Refused::NoAnswer),
            Err(_) => {
                *quiet() = Some(Instant::now() + QUIET);
                Err(Refused::NoAnswer)
            }
        }
    }
}

/// Reads the file, and keeps what it read last.
pub struct Reader {
    path: PathBuf,
    known: Known,
    was: Option<(Arc<Option<String>>, View)>,
    is: Option<(String, View)>,
}

impl Reader {
    pub fn new(path: PathBuf, known: Known) -> Self {
        Self { path, known, was: None, is: None }
    }

    /// The answers to `asks`, from one reading.
    pub fn answer(&mut self, asks: &[&Ask]) -> Vec<Reply> {
        let mut read = Ok(None);
        let mut known = self.known.now();
        for _ in 0..TRIES {
            read = text_now(&self.path, known.as_deref());
            let after = self.known.now();
            if Arc::ptr_eq(&known, &after) {
                break;
            }
            known = after;
            // Saved meanwhile, each time: never a yes.
            read = Err(Refused::Unreadable(Fault::new(FaultKind::FileBusy, "it is saved all the time")));
        }
        let seen = read.and_then(|text| match text {
            Some(text) => self.views(&known, text).map(Some),
            None => Ok(None),
        });
        let one = |ask: &&Ask| -> Answer {
            match &seen {
                Err(refused) => Err(refused.clone()),
                Ok(None) => Ok(None),
                Ok(Some(())) => {
                    let (Some((_, was)), Some((_, is))) = (&self.was, &self.is) else { return Err(Refused::NoAnswer) };
                    let verdict = if ask.form { judge_with(was, is, &ask.here()) } else { judge(was, is, &ask.here()) };
                    match verdict {
                        Verdict::Same => Ok(None),
                        Verdict::Looser(c) => Ok(Some(c)),
                        Verdict::Changed(c) => Err(Refused::Changed(c)),
                        Verdict::Unknown(c) => Err(Refused::Unknown(c)),
                        Verdict::Gone => Err(Refused::Gone),
                    }
                }
            }
        };
        let with_offer = |ask: &&Ask| {
            let answer = one(ask);
            // What was read before is not the file as it is, when that is as it was or could not be read.
            let read = matches!(seen, Ok(Some(()))) && !ask.form;
            let views =
                || self.was.as_ref().zip(self.is.as_ref()).filter(|_| read).map(|((_, was), (_, is))| (was, is));
            let password = views().and_then(|(was, is)| password(was, is, &ask.here()));
            let another = |p: &Password| matches!(p.is, PasswordNow::Another | PasswordNow::New);
            let can = match &answer {
                Ok(_) => password.as_ref().is_some_and(another),
                Err(refused) => matches!(refused, Refused::Changed(_)),
            };
            let offer = views().filter(|_| ask.offer && can).and_then(|(was, is)| offer(was, is, &ask.here()));
            Reply { answer, password, offer: offer.map(Box::new) }
        };
        asks.iter().map(with_offer).collect()
    }

    fn views(&mut self, known: &Arc<Option<String>>, text: String) -> Result<(), Refused> {
        let view = |text: &str| View::of(text).map_err(|e| Refused::Broken(Box::new(e)));
        if self.is.as_ref().is_none_or(|(t, _)| *t != text) {
            self.is = Some((text.clone(), view(&text)?));
        }
        if self.was.as_ref().is_none_or(|(k, _)| !Arc::ptr_eq(k, known)) {
            self.was = Some((known.clone(), view(known.as_deref().unwrap_or_default())?));
        }
        Ok(())
    }
}

/// The file's text, `known` being what it had. `None`: nothing has to be compared, as the file is the
/// one that is known, or there is none and never was.
fn text_now(path: &Path, known: Option<&str>) -> Result<Option<String>, Refused> {
    let had = known.is_some_and(|k| !k.trim().is_empty());
    let read = || match fsutil::read_plain(path) {
        Ok(text) => Ok(text),
        Err(e) => Err(Refused::Unreadable(Fault::io_at(&e, path))),
    };
    let nothing = |t: &Option<String>| t.as_ref().is_none_or(|t| t.trim().is_empty());
    let mut text = read()?;
    if had && nothing(&text) {
        // An editor may move the file away, or empty it, before it writes the new one.
        std::thread::sleep(fsutil::GONE_WAIT);
        text = read()?;
    }
    match text {
        None if known.is_some() => Err(Refused::Missing),
        Some(t) if had && t.trim().is_empty() => Err(Refused::Emptied),
        Some(t) if Some(t.as_str()) == known => Ok(None),
        text => Ok(text),
    }
}

#[cfg(test)]
mod tests;
