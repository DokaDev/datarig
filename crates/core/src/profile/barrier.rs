//! The last barrier before a text about a connection is shown or logged. Every text of ours says what is
//! wrong without quoting the connection string, but a library's words are not ours. So what was handed to
//! a driver is remembered here, and a text that has a piece of it is not let through.

use super::{ConnectionConfig, SSL_MODES, dsn};
use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::{Arc, Mutex, PoisonError};

/// This many characters in a row of something secret are a piece of it.
const PIECE: usize = 4;

/// What a text of a connection must not have in it: any piece of its password, and of its connection
/// string all but the server, the port, the user and the database, when they are known for certain. Clones
/// share what they know. The pieces are kept as numbers, not as text.
#[derive(Clone, Default)]
pub struct Barrier(Arc<Mutex<Known>>);

#[derive(Default)]
struct Known {
    numbers: RandomState,
    pieces: HashSet<u64>,
    /// Whole passwords that are shorter than a piece.
    short: HashSet<u64>,
}

impl std::fmt::Debug for Barrier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Barrier")
    }
}

fn chars(text: &str) -> Vec<char> {
    text.to_lowercase().chars().collect()
}

impl Barrier {
    /// Connection `c` is about to be handed to a driver.
    pub fn learn(&self, c: &ConnectionConfig) {
        let mut allowed = public_words();
        let mut hidden = Vec::new();
        let mut passwords = vec![c.password.clone()];
        match &c.dsn {
            Some(text) => {
                allowed.extend(dsn::names(text));
                hidden.extend([text.clone(), dsn::decode_lossy(text)]);
                hidden.extend(dsn::secrets(text).into_iter().map(|(from, to)| text[from..to].to_string()));
                let login = text.split_once("://").and_then(|(_, t)| t.rsplit_once('@')?.0.split_once(':'));
                passwords.extend(login.map(|(_, p)| p.to_string()));
                // Each value on its own, whatever the form is: a short one counts as a whole only.
                let options = text.split([';', '&', '?', ' ', '\n', '\t']).filter_map(|o| o.split_once('='));
                let secret = options.filter(|(k, _)| dsn::holds_password(k.trim()) == Some(true));
                passwords.extend(secret.map(|(_, v)| v.trim_matches(['\'', '"', '{', '}']).to_string()));
                for p in dsn::conninfo(text).unwrap_or_default() {
                    hidden.push(p.value);
                }
            }
            None if c.misread_address() => hidden.extend([c.host.clone(), c.user.clone(), c.database.clone()]),
            None => allowed.extend([c.host.clone(), c.user.clone(), c.database.clone()]),
        }
        let decoded: Vec<String> = passwords.iter().map(|p| dsn::decode_lossy(p)).collect();
        passwords.extend(decoded);
        self.add(&allowed, &hidden, &passwords);
    }

    /// A password or a passphrase of its own, such as an SSH tunnel's.
    pub fn learn_secret(&self, secret: &str) {
        self.add(&public_words(), &[], &[secret.to_string()]);
    }

    fn add(&self, allowed: &[String], hidden: &[String], passwords: &[String]) {
        let allowed: Vec<Vec<char>> = allowed.iter().map(|a| chars(a)).collect();
        let allowed: HashSet<&[char]> = allowed.iter().flat_map(|a| a.windows(PIECE)).collect();
        let mut known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        for text in hidden.iter().chain(passwords).map(|t| chars(t)) {
            for piece in text.windows(PIECE).filter(|p| !allowed.contains(p)) {
                let n = known.numbers.hash_one(piece);
                known.pieces.insert(n);
            }
        }
        for p in passwords.iter().map(|p| chars(p.trim())) {
            if p.len() < PIECE && p.iter().any(|c| c.is_alphanumeric()) {
                let n = known.numbers.hash_one(p.as_slice());
                known.short.insert(n);
            }
        }
    }

    /// `text` has a piece in it that must not be shown.
    pub fn holds(&self, text: &str) -> bool {
        let known = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let text = chars(text);
        let has = |set: &HashSet<u64>, p: &[char]| set.contains(&known.numbers.hash_one(p));
        if text.windows(PIECE).any(|p| has(&known.pieces, p)) {
            return true;
        }
        // A short one counts as a word of its own only.
        let edge = |i: Option<usize>| i.and_then(|i| text.get(i)).is_none_or(|c| !c.is_alphanumeric());
        !known.short.is_empty()
            && (1..PIECE).any(|len| {
                let mut all = text.windows(len).enumerate();
                all.any(|(i, p)| edge(i.checked_sub(1)) && edge(Some(i + len)) && has(&known.short, p))
            })
    }
}

/// Words that say nothing about a connection, also when a password is one of them.
fn public_words() -> Vec<String> {
    let schemes = ["postgres", "postgresql", "mysql", "mariadb", "sqlserver", "mssql"];
    let schemes = schemes.iter().flat_map(|s| [format!("{s}://"), format!("jdbc:{s}://")]);
    let options = dsn::known_options().flat_map(|o| [format!("{o}="), format!(" {o} ")]);
    // How servers and libraries begin their commonest answers.
    let answers = [
        "localhost",
        "access denied for user '",
        "(using password: yes)",
        "password authentication failed for user \"",
        "login failed for user '",
        "error connecting to server: connection refused (os error ",
    ];
    schemes.chain(options).chain(SSL_MODES.iter().chain(&answers).map(|w| w.to_string())).collect()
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
        for text in ["option `cret`", "S@CR", "s%40c", "the typedOne", "for tool7"] {
            assert!(b.holds(text), "{text}");
        }
        for text in [
            "",
            "no connection to db.example:6543 for app in shop",
            "not a postgres:// URL",
            "password authentication failed for user \"app\"",
            "error connecting to server: Connection refused (os error 61)",
        ] {
            assert!(!b.holds(text), "{text}");
        }
        assert_eq!(format!("{b:?}"), "Barrier");
    }

    #[test]
    fn nothing_of_an_address_that_is_not_certain_goes_through() {
        let b = knows("Server=srv.example;User Id=admin;Pwd=x1", "");
        for text in ["srv.example", "user admin", "it is x1", "`x1`"] {
            assert!(b.holds(text), "{text}");
        }
        assert!(!b.holds("x12 and 0x1 are other words"));
        let c = ConnectionConfig { host: "srv;password=hidden9".into(), ..ConnectionConfig::default() };
        let b = Barrier::default();
        b.learn(&c);
        assert!(b.holds("cannot find dden9"));
    }

    #[test]
    fn a_password_that_is_the_users_name_hides_no_message() {
        let b = knows("postgres://postgres:postgres@localhost/postgres", "password");
        assert!(!b.holds("password authentication failed for user \"postgres\""));
        // Nor does one of the words of a common answer, and what else is in it still counts.
        let b = knows("postgres://app@h/d?nosuch=1", "access99");
        assert!(!b.holds("Access denied for user 'app'@'h' (using password: YES)"));
        assert!(!b.holds("option #1 is not supported") && b.holds("it is ss99"));
        let b = Barrier::default();
        b.learn_secret("pass phrase");
        assert!(b.holds("bad phrase"));
    }
}
