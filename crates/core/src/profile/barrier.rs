//! The last barrier before a text about a connection is shown or logged. Every text of ours says what is
//! wrong without quoting the connection string, but a library's words are not ours. So what was handed to
//! a driver is remembered here, and a text that has a piece of it is not let through. What such a text says
//! is told all the same, as far as it is the server's code or a common reason ([`kept`]).

use super::{ConnectionConfig, SSL_MODES, dsn};
use crate::engine::EngineId;
use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::{Arc, Mutex, PoisonError};

/// This many characters in a row of something secret are a piece of it.
const PIECE: usize = 4;

/// What a text of a connection must not have in it: any piece of its password, or of an option that may hold
/// one, and any piece of a connection string that is not known for certain. Clones share what they know. The
/// pieces are kept as numbers, not as text.
///
/// A password that is short, or a plain word, counts only where it stands as a word of its own, and not at
/// all when it is a word that is shown anyway: the name of the user, say, or `database`.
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

/// The words of `text`.
fn words(text: &[char]) -> impl Iterator<Item = &[char]> {
    text.split(|c| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

/// `text` as it is, and with what it has encoded.
fn both(text: &str) -> [String; 2] {
    [text.to_string(), dsn::decode_lossy(text)]
}

impl Barrier {
    /// Connection `c` is about to be handed to a driver.
    pub fn learn(&self, c: &ConnectionConfig) {
        let mut allowed = public_words();
        // Of what is not known for certain, every piece counts.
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
                // The value of each option that may hold a password, whatever the form is.
                let options = text.split([';', '&', '?', ' ', '\n', '\t']).filter_map(|o| o.split_once('='));
                // One that is not understood counts, but not by a short value.
                let counts = |k: &str, v: &str| match dsn::holds_password(k.trim()) {
                    Some(is) => is,
                    None => v.chars().count() >= PIECE,
                };
                let values = options.filter(|(k, v)| counts(k, v));
                secret.extend(values.flat_map(|(_, v)| both(v.trim_matches(['\'', '"', '{', '}']))));
                // A URL reads as one pair with all of it as the key.
                let pairs = dsn::conninfo(text).filter(|_| !text.contains("://")).unwrap_or_default().into_iter();
                secret.extend(pairs.filter(|p| counts(&p.key, &p.value)).map(|p| p.value));
                // One that begins with a blank or a quote can have more of them in it.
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

    /// A password or a passphrase of its own, such as an SSH tunnel's.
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
            // As it is typed: `Summer`, but not `sUmMer`.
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

    /// `text` has a piece in it that must not be shown.
    pub fn holds(&self, text: &str) -> bool {
        let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let text = chars(text);
        let has = |set: &HashSet<u64>, p: &[char]| set.contains(&known.numbers.hash_one(p));
        if text.windows(PIECE).any(|p| has(&known.pieces, p)) || words(&text).any(|w| has(&known.words, w)) {
            return true;
        }
        // A short one can have another character than a letter in it.
        let edge = |i: Option<usize>| i.and_then(|i| text.get(i)).is_none_or(|c| !c.is_alphanumeric());
        !known.words.is_empty()
            && (1..PIECE).any(|len| {
                let mut all = text.windows(len).enumerate();
                all.any(|(i, p)| edge(i.checked_sub(1)) && edge(Some(i + len)) && has(&known.words, p))
            })
    }
}

/// Words that say nothing about a connection, also when a password is one of them.
fn public_words() -> Vec<String> {
    let schemes = EngineId::ALL.iter().flat_map(|e| e.spec().url_schemes);
    let schemes = schemes.flat_map(|s| [format!("{s}://"), format!("jdbc:{s}://")]);
    let options = dsn::known_options().flat_map(|o| [format!("{o}="), format!(" {o} ")]);
    // The words of the commonest answers of servers and libraries, without what differs in them.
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

/// A common reason why a server does not open a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    LoginRefused,
    NoDatabase,
    TooMany,
    /// It is starting or shutting down.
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

/// What can be told of a server's `text` that is not let through: the reason, when it is a common one, and
/// the server's code. `code`: the code, when the text does not have it. Nothing of either is taken from
/// what the text quotes.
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
    // `ERROR 1045 (28000): `, `Msg 18456, Level 14, State 1: `: the drivers write them so.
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

/// A SQLSTATE as it is told.
fn number_of(code: &str) -> Option<String> {
    let is = code.len() == 5 && code.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_uppercase());
    is.then(|| format!("SQLSTATE {code}"))
}

/// The line of the error log in place of `text`, which is not let through.
pub fn left_out(text: &str) -> String {
    let (reason, code) = kept(text, None);
    let told: Vec<String> = reason.map(|r| r.log().to_string()).into_iter().chain(code).collect();
    let told = if told.is_empty() { String::new() } else { format!("; {}", told.join(", ")) };
    format!("(left out: it has a part of the connection string or its password in it{told})")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn knows(dsn: &str, password: &str) -> Barrier {
        let b = Barrier::default();
        b.learn(&ConnectionConfig { dsn: Some(dsn.into()), password: password.into(), ..ConnectionConfig::default() });
        b
    }

    #[test]
    fn a_piece_of_a_password_is_held_back() {
        let b = knows("postgres://app:s%40cretWord@db.example:6543/shop?application_name=tool7", "typedOne");
        for text in ["option `cret`", "S@CR", "s%40c", "the typedOne"] {
            assert!(b.holds(text), "{text}");
        }
        for text in [
            "",
            "no connection to db.example:6543 for app in shop",
            "not a postgres:// URL",
            "password authentication failed for user \"app\"",
            "error connecting to server: Connection refused (os error 61)",
            // An option that holds no password.
            "for tool7",
        ] {
            assert!(!b.holds(text), "{text}");
        }
        assert_eq!(format!("{b:?}"), "Barrier");
    }

    #[test]
    fn nothing_of_an_address_that_is_not_certain_goes_through() {
        let b = knows("Server=srv.example;User Id=bosun;Pwd=x1", "");
        for text in ["srv.example", "user bosun", "it is x1", "`x1`"] {
            assert!(b.holds(text), "{text}");
        }
        assert!(!b.holds("x12 and 0x1 are other words"));
        let c = ConnectionConfig { host: "srv;password=hidden9".into(), ..ConnectionConfig::default() };
        let b = Barrier::default();
        b.learn(&c);
        assert!(b.holds("cannot find dden9"));
    }

    /// What the servers say, with what differs in it.
    fn answers(user: &str, database: &str) -> Vec<String> {
        vec![
            format!("FATAL: password authentication failed for user \"{user}\""),
            format!("FATAL: database \"{database}\" does not exist"),
            format!(
                "FATAL: no pg_hba.conf entry for host \"10.0.0.5\", user \"{user}\", database \"{database}\", no encryption"
            ),
            format!("FATAL: role \"{user}\" is not permitted to log in"),
            "FATAL: sorry, too many clients already".into(),
            "FATAL: the database system is starting up".into(),
            "FATAL: the database system is in recovery mode".into(),
            "FATAL: database \"shop\" is not currently accepting connections".into(),
            "FATAL: permission denied for database \"shop\" (User does not have CONNECT privilege.)".into(),
            format!("ERROR 1045 (28000): Access denied for user '{user}'@'10.0.0.5' (using password: YES)"),
            format!("ERROR 1049 (42000): Unknown database '{database}'"),
            "ERROR 1040 (08004): Too many connections".into(),
            format!("Msg 18456, Level 14, State 1: Login failed for user '{user}'."),
            format!(
                "Msg 4060, Level 11, State 1: Cannot open database \"{database}\" requested by the login. The login failed."
            ),
        ]
    }

    #[test]
    fn a_common_password_hides_no_answer() {
        let hidden = |user: &str, password: &str| {
            let fields = ConnectionConfig {
                host: "db.example".into(),
                user: user.into(),
                database: "shop".into(),
                password: password.into(),
                ..ConnectionConfig::default()
            };
            let written = format!("postgres://{user}:{password}@db.example/shop");
            let texts = answers(user, "shop");
            let held = |b: &Barrier| texts.iter().filter(|t| b.holds(t)).cloned().collect::<Vec<_>>();
            let b = Barrier::default();
            b.learn(&fields);
            [held(&b), held(&knows(&written, password))].concat()
        };
        for name in ["app", "postgres", "root", "sa", "dev", "a1", "web-1"] {
            assert_eq!(hidden(name, name), Vec::<String>::new(), "{name}");
        }
        for password in [
            "password",
            "database",
            "user",
            "server",
            "datarig",
            "login",
            "system",
            "host",
            "failed",
            "YES",
            "access",
            "connect",
            "permission",
            "recovery",
            "accepting",
            "development",
            "client",
            "test",
            "typed",
            "admin",
            "Password",
            "secret",
            "changeme",
        ] {
            assert_eq!(hidden("app", password), Vec::<String>::new(), "{password}");
        }
    }

    #[test]
    fn an_option_that_holds_no_password_hides_nothing() {
        let b = knows("postgres://app:hunterX9@h/d?connect_timeout=10&application_name=host&nosuch=0", "");
        assert!(
            !b.holds("FATAL: no pg_hba.conf entry for host \"10.0.0.5\", user \"app\", database \"d\", no encryption")
        );
        assert!(b.holds("it is unterX9"));
        // A password after a blank or a quote is learnt whole.
        for text in ["mariadb://h:1/d?pass= '54hunterX9", "host=h password= 'a hunterX9'", "Server=h;Pwd={a hunterX9}"]
        {
            assert!(knows(text, "").holds("it is nterX"), "{text}");
        }
    }

    #[test]
    fn a_plain_word_counts_only_as_a_word_of_its_own() {
        let b = knows("postgres://app:typed@h/d", "");
        assert!(b.holds("option `typed`") && b.holds("TYPED") && !b.holds("mistyped"));
        // One that is no plain word counts in pieces.
        let b = knows("postgres://app:tYped@h/d", "");
        assert!(b.holds("mistyped"));
    }

    #[test]
    fn what_a_text_says_is_told_when_it_is_left_out() {
        use Reason::*;
        let told = |t: &str| kept(t, None);
        let some = |r, c: &str| (Some(r), Some(c.to_string()));
        assert_eq!(told("ERROR 1045 (28000): Access denied for x"), some(LoginRefused, "ERROR 1045, 28000"));
        assert_eq!(told("Msg 4060, Level 11, State 1: x"), some(NoDatabase, "Msg 4060"));
        assert_eq!(kept("FATAL: x", Some("57P03")), some(NotReady, "SQLSTATE 57P03"));
        assert_eq!(told("FATAL: database \"x\" does not exist"), (Some(NoDatabase), None));
        // Nothing that is quoted.
        for text in ["ERROR hunter (28000): x", "ERROR 1045 (hunte): x", "Msg 12345678", "Msg 123 x", "x"] {
            assert_eq!(told(text), (None, None), "{text}");
        }
        assert!(left_out("shop: Msg 18456, Level 14, State 1: x").ends_with("; login refused, Msg 18456)"));
    }

    #[test]
    fn a_secret_of_its_own() {
        // Nor does one of the words of a common answer, and what else is in it still counts.
        let b = knows("postgres://app@h/d?nosuch=1", "access99");
        assert!(!b.holds("Access denied for user 'app'@'h' (using password: YES)"));
        assert!(b.holds("it is ss99"));
        let b = Barrier::default();
        b.learn_secret("pass phrase");
        assert!(b.holds("bad phrase"));
    }
}
