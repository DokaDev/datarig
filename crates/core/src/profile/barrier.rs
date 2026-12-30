//! Checks on the texts of a connection.

use super::{ConnectionConfig, SSL_MODES, dsn};
use crate::engine::EngineId;
use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::{Arc, Mutex, PoisonError};

const PIECE: usize = 4;

#[derive(Clone, Default)]
pub struct Barrier(Arc<Mutex<Known>>);

#[derive(Default)]
struct Known {
    numbers: RandomState,
    pieces: HashSet<u64>,
    words: HashSet<u64>,
}

impl std::fmt::Debug for Barrier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Barrier")
    }
}

fn chars(text: &str) -> Vec<char> {
    text.to_lowercase().chars().collect()
}

fn words(text: &[char]) -> impl Iterator<Item = &[char]> {
    text.split(|c| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

fn both(text: &str) -> [String; 2] {
    [text.to_string(), dsn::decode_lossy(text)]
}

impl Barrier {
    pub fn learn(&self, c: &ConnectionConfig) {
        let mut allowed = public_words();
        let mut unclear = Vec::new();
        let mut secret = vec![c.password.clone()];
        match &c.dsn {
            Some(text) => {
                allowed.extend(dsn::names(text));
                if !dsn::certain(text) {
                    unclear.extend(both(text));
                }
                let login = text.split_once("://").and_then(|(_, t)| t.rsplit_once('@')?.0.split_once(':'));
                secret.extend(login.into_iter().flat_map(|(_, p)| both(p)));
                let options = text.split([';', '&', '?', ' ', '\n', '\t']).filter_map(|o| o.split_once('='));
                let counts = |k: &str, v: &str| match dsn::holds_password(k.trim()) {
                    Some(is) => is,
                    None => v.chars().count() >= PIECE,
                };
                let values = options.filter(|(k, v)| counts(k, v));
                secret.extend(values.flat_map(|(_, v)| both(v.trim_matches(['\'', '"', '{', '}']))));
                let pairs = dsn::conninfo(text).filter(|_| !text.contains("://")).unwrap_or_default().into_iter();
                secret.extend(pairs.filter(|p| counts(&p.key, &p.value)).map(|p| p.value));
                let mut rest = text.as_str();
                while let Some(at) = dsn::after_a_password_key(rest) {
                    rest = &rest[at..];
                    if rest.starts_with(|c: char| c.is_whitespace() || "'\"{".contains(c)) {
                        let value = rest.split([';', '&', '?', '\n']).next().unwrap_or_default().trim();
                        secret.extend(both(value.trim_matches(['\'', '"', '{', '}'])));
                    }
                }
            }
            None => {
                let mut name = |text: &str, hidden: bool| match hidden {
                    true => unclear.push(text.to_string()),
                    false => allowed.push(text.to_string()),
                };
                name(&c.host, dsn::misread_server(&c.host));
                name(&c.user, dsn::secret_of_user(&c.user).is_some());
                name(&c.database, dsn::secret_of_field(&c.database).is_some());
            }
        }
        self.add(&allowed, &unclear, &secret);
    }

    pub fn learn_secret(&self, secret: &str) {
        self.add(&public_words(), &[], &[secret.to_string()]);
    }

    fn add(&self, allowed: &[String], unclear: &[String], secret: &[String]) {
        let allowed: Vec<Vec<char>> = allowed.iter().map(|a| chars(a)).collect();
        let shown_words: HashSet<&[char]> = allowed.iter().flat_map(|a| words(a).chain([a.as_slice()])).collect();
        let shown_pieces: HashSet<&[char]> = allowed.iter().flat_map(|a| a.windows(PIECE)).collect();
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut whole = Vec::new();
        for s in secret {
            let text = chars(s.trim());
            let plain = s.trim().chars().all(char::is_alphabetic) && !s.trim().chars().skip(1).any(char::is_uppercase);
            if shown_words.contains(text.as_slice()) || !text.iter().any(|c| c.is_alphanumeric()) {
                continue;
            }
            if plain || text.len() < PIECE {
                let n = known.numbers.hash_one(text.as_slice());
                known.words.insert(n);
            } else {
                whole.push(text);
            }
        }
        whole.extend(unclear.iter().map(|t| chars(t)));
        for piece in whole.iter().flat_map(|t| t.windows(PIECE)).filter(|p| !shown_pieces.contains(p)) {
            let n = known.numbers.hash_one(piece);
            known.pieces.insert(n);
        }
    }

    pub fn holds(&self, text: &str) -> bool {
        let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let text = chars(text);
        let has = |set: &HashSet<u64>, p: &[char]| set.contains(&known.numbers.hash_one(p));
        if text.windows(PIECE).any(|p| has(&known.pieces, p)) || words(&text).any(|w| has(&known.words, w)) {
            return true;
        }
        let edge = |i: Option<usize>| i.and_then(|i| text.get(i)).is_none_or(|c| !c.is_alphanumeric());
        !known.words.is_empty()
            && (1..PIECE).any(|len| {
                let mut all = text.windows(len).enumerate();
                all.any(|(i, p)| edge(i.checked_sub(1)) && edge(Some(i + len)) && has(&known.words, p))
            })
    }
}

fn public_words() -> Vec<String> {
    let schemes = EngineId::ALL.iter().flat_map(|e| e.spec().url_schemes);
    let schemes = schemes.flat_map(|s| [format!("{s}://"), format!("jdbc:{s}://")]);
    let options = dsn::known_options().flat_map(|o| [format!("{o}="), format!(" {o} ")]);
    let answers = [
        "localhost",
        "datarig",
        "fatal: password authentication failed for user \"",
        "fatal: database \"",
        "\" does not exist",
        "fatal: role \"",
        "\" is not permitted to log in",
        "fatal: no pg_hba.conf entry for host \"",
        "\", user \"",
        "\", database \"",
        "\", no encryption",
        "\", ssl encryption",
        "fatal: sorry, too many clients already",
        "fatal: remaining connection slots are reserved for",
        "fatal: the database system is starting up",
        "fatal: the database system is shutting down",
        "access denied for user '",
        "' (using password: yes)",
        "' (using password: no)",
        "' to database '",
        "unknown database '",
        "too many connections",
        "host '",
        "' is not allowed to connect to this mysql server",
        "' is not allowed to connect to this mariadb server",
        "login failed for user '",
        "cannot open database \"",
        "\" requested by the login. the login failed.",
        "error connecting to server: connection refused (os error ",
        "failed to lookup address information",
        "connection timed out",
        "fatal: the database system is in recovery mode",
        "fatal: the database system is not accepting connections",
        "\" is not currently accepting connections",
        "permission denied for database",
        "user does not have connect privilege",
        "server closed the connection unexpectedly",
        "system admin root client test",
    ];
    schemes.chain(options).chain(SSL_MODES.iter().chain(&answers).map(|w| w.to_string())).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    LoginRefused,
    NoDatabase,
    TooMany,
    NotReady,
    WantsTls,
}

impl Reason {
    fn log(self) -> &'static str {
        match self {
            Reason::LoginRefused => "login refused",
            Reason::NoDatabase => "no such database",
            Reason::TooMany => "too many connections",
            Reason::NotReady => "the server is starting or shutting down",
            Reason::WantsTls => "the server wants TLS",
        }
    }
}

pub fn kept(text: &str, code: Option<&str>) -> (Option<Reason>, Option<String>) {
    let digits = |after: &str| {
        let (_, rest) = text.split_once(after)?;
        let end = rest.find(|c: char| !c.is_ascii_digit())?;
        (3..=5).contains(&end).then(|| (rest[..end].to_string(), &rest[end..]))
    };
    let state = |rest: &str| {
        let state = rest.strip_prefix(" (")?.split_once("): ")?.0;
        let is = state.len() == 5 && state.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase());
        is.then(|| state.to_string())
    };
    let mysql = digits("ERROR ").and_then(|(n, rest)| Some((n, state(rest)?)));
    let mssql = digits("Msg ").filter(|(_, rest)| rest.starts_with(", Level ")).map(|(n, _)| n);
    let number = mysql.as_ref().map(|(n, _)| n.as_str()).or(mssql.as_deref()).or(code).unwrap_or_default();
    let lower = text.to_lowercase();
    let says = |all: &[&str]| all.iter().any(|w| lower.contains(w));
    let reason = match number {
        "28P01" | "28000" | "1045" | "1698" | "18456" => Some(Reason::LoginRefused),
        "3D000" | "1049" | "4060" => Some(Reason::NoDatabase),
        "53300" | "1040" | "1203" => Some(Reason::TooMany),
        "57P03" | "57P01" | "1053" => Some(Reason::NotReady),
        "3159" => Some(Reason::WantsTls),
        "" if says(&["authentication failed", "access denied", "login failed", "pg_hba.conf"]) => {
            Some(Reason::LoginRefused)
        }
        "" if says(&["unknown database", "cannot open database"]) => Some(Reason::NoDatabase),
        "" if lower.contains("database \"") && lower.contains("\" does not exist") => Some(Reason::NoDatabase),
        "" if says(&["too many c"]) => Some(Reason::TooMany),
        "" if says(&["is starting up", "is shutting down"]) => Some(Reason::NotReady),
        _ => None,
    };
    let told = mysql.as_ref().map(|(n, s)| format!("ERROR {n}, {s}")).or(mssql.as_ref().map(|n| format!("Msg {n}")));
    (reason, told.or_else(|| number_of(number)))
}

fn number_of(code: &str) -> Option<String> {
    let is = code.len() == 5 && code.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase());
    is.then(|| format!("SQLSTATE {code}"))
}

pub fn left_out(text: &str) -> String {
    let (reason, code) = kept(text, None);
    let told: Vec<String> = reason.map(|r| r.log().to_string()).into_iter().chain(code).collect();
    let told = if told.is_empty() { String::new() } else { format!("; {}", told.join(", ")) };
    format!("(left out: it has a part of the connection string or its password in it{told})")
}
