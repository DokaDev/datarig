//! What of a connection string may be shown: a string of the user's can hold a password, in more places
//! than one, and one that is not written as it has to be can hold it where a host or an option should be.
//! So nothing is shown but what was read for certain ([`address`]), and where the string itself is on the
//! screen, to be edited, all that may be a password is hidden ([`secrets`]).

use super::{ConninfoPair, conninfo, decode, parse, url_params};
use std::ops::Range;

/// Where a connection string leads to, for lists and titles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Address {
    /// `host:port`, several with commas.
    pub hosts: String,
    pub database: String,
    pub sslmode: String,
}

/// Options that hold no password.
const PLAIN: [&str; 30] = [
    "host",
    "hostaddr",
    "port",
    "user",
    "dbname",
    "options",
    "application_name",
    "fallback_application_name",
    "connect_timeout",
    "tcp_user_timeout",
    "keepalives",
    "keepalives_idle",
    "keepalives_interval",
    "keepalives_retries",
    "keepalives_count",
    "target_session_attrs",
    "load_balance_hosts",
    "channel_binding",
    "client_encoding",
    "sslmode",
    "sslnegotiation",
    "sslrootcert",
    "sslcert",
    "sslkey",
    "gssencmode",
    "replication",
    "ssl-mode",
    "charset",
    "encrypt",
    "trustservercertificate",
];

/// Options that hold a password, or lead to one.
const PASSWORDS: [&str; 6] = ["password", "sslpassword", "passwd", "pwd", "pass", "passfile"];

/// The names of the options that are known here.
pub fn known_options() -> impl Iterator<Item = &'static str> {
    PLAIN.into_iter().chain(PASSWORDS)
}

/// Whether option `key` holds a password. `None`: it is not known here, so it may.
pub fn holds_password(key: &str) -> Option<bool> {
    let is = |k: &&str| k.eq_ignore_ascii_case(key);
    if PASSWORDS.iter().any(is) { Some(true) } else { PLAIN.iter().any(is).then_some(false) }
}

/// How an error text calls option `key` of connection string `text`: by its name when that is one of
/// [`known_options`], which says nothing about the text, else by its number, never as it is written: it can be
/// the end of a password.
pub fn option_name(text: &str, key: &str) -> String {
    if let Some(known) = known_options().find(|k| k.eq_ignore_ascii_case(key)) {
        return known.to_string();
    }
    let all: Vec<String> = match url(text) {
        Some(_) => url_params(text).unwrap_or_default().into_iter().map(|(k, _)| k).collect(),
        None => conninfo(text).unwrap_or_default().into_iter().map(|p| p.key).collect(),
    };
    all.iter().position(|k| k == key).map_or_else(|| "?".into(), |i| format!("#{}", i + 1))
}

/// The servers, the users and the databases of connection string `text`, as written and decoded. None when it
/// is not known for certain ([`certain`]).
pub fn names(text: &str) -> Vec<String> {
    if !certain(text) {
        return Vec::new();
    }
    let Some(u) = url(text) else {
        let named = |p: &ConninfoPair| ["host", "hostaddr", "port", "user", "dbname"].contains(&p.key.as_str());
        return conninfo(text).unwrap_or_default().into_iter().filter(named).map(|p| p.value).collect();
    };
    let user = u.login.as_ref().map(|l| l.start..u.password_at().unwrap_or(l.end));
    let written = [Some(u.hosts.clone()), Some(u.database.clone()), user].into_iter().flatten().map(|r| &text[r]);
    written.flat_map(|t| [t.to_string(), decode_lossy(t)]).collect()
}

/// `text` with every `%XX` that can be read as what it stands for.
pub fn decode_lossy(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = text.get(i + 1..i + 3).filter(|h| b[i] == b'%' && h.bytes().all(|c| c.is_ascii_hexdigit()));
        let byte = hex.and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(byte.unwrap_or(b[i]));
        i += if byte.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Where the value begins that follows the name of a password and an equals sign, whatever is before it.
pub fn after_a_password_key(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    let value = |key: &str| {
        let mut ends = lower.match_indices(key).map(|(i, _)| i + key.len());
        ends.find_map(|i| {
            let equals = lower[i..].find(|c: char| !c.is_whitespace())? + i;
            lower[equals..].starts_with('=').then_some(equals + 1)
        })
    };
    PASSWORDS.into_iter().filter_map(value).min()
}

/// What ends a part of a URL for other programs, or began one that is not encoded: a password may be next to
/// it.
const ENDS: [char; 3] = ['@', ';', '#'];

/// The value of a field for a server has more in it than a name: a whole address was pasted there.
pub fn misread_server(text: &str) -> bool {
    text.contains("://")
        || text.rfind('@').is_some_and(|i| i > 0)
        || text.contains(';')
        || secret_of_field(text).is_some()
}

/// The byte ranges of the value of a field for a server that must not be shown.
pub fn secrets_of_server(text: &str) -> Vec<(usize, usize)> {
    match misread_server(text) {
        true if text.contains("://") => secrets(text),
        true => {
            let login = text.rfind('@').filter(|i| *i > 0).map(|at| (0, at));
            let options = text.find(';').map(|i| (i + 1, text.len()));
            login.into_iter().chain(options.or(secret_of_field(text))).collect()
        }
        false => Vec::new(),
    }
}

/// `text` has a password as an option after a semicolon, as other programs write them.
fn lists_options(text: &str) -> bool {
    // Before a question mark an ampersand joins no options either.
    let server = text.split('?').next().unwrap_or_default().split([';', '&']).skip(1);
    let mut all = server.chain(text.split_once(';').map_or("", |(_, o)| o).split([';', '&']));
    all.any(|o| o.split_once('=').is_some_and(|(k, _)| holds_password(k.trim()) == Some(true)))
}

/// The byte range of a user or a database, as it stands in a field of its own, that must not be shown:
/// options with a password that were pasted with it. A name can have a semicolon of its own.
pub fn secret_of_field(text: &str) -> Option<(usize, usize)> {
    let options = text.find([';', '&']).filter(|_| lists_options(text)).map(|i| i + 1);
    let from = options.into_iter().chain(after_a_password_key(text)).min();
    from.filter(|i| *i < text.len()).map(|i| (i, text.len()))
}

/// The same of a user, who has no colon in the name: what follows one is a password, as in a URL.
pub fn secret_of_user(text: &str) -> Option<(usize, usize)> {
    let from = text.find(':').map(|i| i + 1).into_iter().chain(secret_of_field(text).map(|(i, _)| i)).min();
    from.filter(|i| *i < text.len()).map(|i| (i, text.len()))
}

/// Whether the server that a driver would look up for connection string `text` is none: it is no name, or it
/// may be a piece of the password, and would go to the name server. This is the only reason not to connect.
/// Whatever else is odd in the text changes what is shown of it, and not where it leads. `by`: who reads it.
pub fn misread(text: &str, by: Reader) -> bool {
    match url(text) {
        Some(u) => {
            let start = u.text.find("://").map_or(0, |i| i + 3);
            let hosts = match text[start..].find('@').filter(|_| by == Reader::Library) {
                Some(at) => {
                    let from = start + at + 1;
                    from..text[from..].find(['/', '?']).map_or(text.len(), |i| from + i)
                }
                None => u.hosts.clone(),
            };
            let servers = &text[hosts.clone()];
            // One more at sign may be the one before the server, and options before it may have the server.
            let options = text[hosts.end..].find('?').map_or(text.len(), |i| hosts.end + i);
            let later = text[hosts.end..options].contains('@')
                || u.options.iter().any(|o| {
                    let first = o.start < hosts.end;
                    !first && text[o.clone()].contains('@') && (hosts.start == start || u.option(o) != Some(false))
                });
            // A port may be left out after its colon.
            !servers.split(',').all(|s| is_server(s.strip_suffix(':').unwrap_or(s)))
                || (later
                    || lists_options(&text[..hosts.start])
                    || after_a_password_key(&text[..hosts.start]).is_some())
                    && !servers.split(',').all(is_no_password)
        }
        None => conninfo(text).is_some_and(|all| {
            let of = |key: &'static str| all.iter().filter(move |p| p.key == key);
            // Next to an address the name is only what a certificate is checked against.
            let looked_up = of("hostaddr").next().is_none();
            let name = |h: &str| is_host(h.trim()) || is_socket_folder(h);
            of("host").chain(of("hostaddr")).any(|p| secret_of_field(&p.value).is_some())
                || looked_up && of("host").any(|p| !p.value.split(',').all(name))
        }),
    }
}

/// Who reads a URL for its server, which differs where an at sign is not encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    /// [`parse`]: the last at sign before the path is the one before the server.
    Own,
    /// PostgreSQL's library: the first one of all is.
    Library,
}

/// `localhost` or an address: that is no piece of a password. A name can be one, `me@mail.example/1`.
fn is_no_password(server: &str) -> bool {
    let name = server.rsplit_once(':').map_or(server, |(name, _)| name);
    server.starts_with('[') || name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::Ipv4Addr>().is_ok()
}

/// Whether URL `text` can be taken apart into fields: the server is known for certain, and so is each option,
/// as a file that one names gets a field too. What must not be shown of a user or a database is hidden there
/// as well ([`secret_of_field`]).
pub fn splits(text: &str) -> bool {
    url(text).is_some_and(|u| !misread(text, Reader::Own) && u.options.iter().all(|o| u.is_option(o)))
}

/// A URL in its parts, with where each is in the text.
struct Url<'a> {
    text: &'a str,
    /// The user and the password, without the at sign after them.
    login: Option<Range<usize>>,
    hosts: Range<usize>,
    database: Range<usize>,
    options: Vec<Range<usize>>,
}

fn url(text: &str) -> Option<Url<'_>> {
    let scheme = text.find("://")?;
    // One further on is in a value, or in a password.
    let name = text[..scheme].trim_start().to_ascii_lowercase();
    let name = name.strip_prefix("jdbc:").unwrap_or(&name);
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return None;
    }
    let from = scheme + 3;
    let query = text[from..].find('?').map(|i| from + i);
    let end = query.unwrap_or(text.len());
    let slash = text[from..end].find('/').map_or(end, |i| from + i);
    let at = text[from..slash].rfind('@').map(|i| from + i);
    let mut options = Vec::new();
    if let Some(q) = query {
        let mut start = q + 1;
        for o in text[q + 1..].split('&') {
            options.push(start..start + o.len());
            start += o.len() + 1;
        }
    }
    Some(Url {
        text,
        login: at.map(|at| from..at),
        hosts: at.map_or(from, |at| at + 1)..slash,
        database: (slash + 1).min(end)..end,
        options,
    })
}

impl Url<'_> {
    /// Where the user's name ends in the login.
    fn password_at(&self) -> Option<usize> {
        let login = self.login.clone()?;
        colon(&self.text[login.clone()]).map(|i| login.start + i)
    }

    /// Whether option `o` holds a password ([`holds_password`]).
    fn option(&self, o: &Range<usize>) -> Option<bool> {
        let key = self.text[o.clone()].split('=').next().unwrap_or_default();
        decode(key).ok().and_then(|k| holds_password(&k))
    }

    /// Each part is what it looks like. A password that is not encoded can end the server's part, or
    /// the text before the options, too early: then an at sign is left further on.
    fn certain(&self) -> bool {
        self.well_written() && self.with_options().next().is_none()
    }

    fn well_written(&self) -> bool {
        let hosts = &self.text[self.hosts.clone()];
        // The user's name has no at sign: the form takes a typed password out at the first one, and a
        // second one comes from the password.
        let user = self.login.as_ref().map_or("", |l| &self.text[l.start..self.password_at().unwrap_or(l.end)]);
        !user.contains(ENDS)
            && !lists_options(self.text)
            && hosts.split(',').all(is_server)
            && self.text[self.hosts.end..self.options.first().map_or(self.text.len(), |o| o.start)].find(ENDS).is_none()
            && decode(&self.text[self.database.clone()]).is_ok()
            && self.options.iter().all(|o| self.is_option(o))
            && self.unclear().next().is_none()
    }

    /// Option `o` is one, as it has to be written: nothing else can be in it.
    fn is_option(&self, o: &Range<usize>) -> bool {
        let o = &self.text[o.clone()];
        let (key, value) = o.split_once('=').unwrap_or((o, ""));
        after_a_password_key(value).is_none()
            && !o.contains(ENDS)
            && decode(key).is_ok_and(|k| k.is_empty() || is_key(&k))
            && decode(o).is_ok()
    }

    /// The user and the database, as written.
    fn names(&self) -> impl Iterator<Item = Range<usize>> {
        let user = self.login.as_ref().map(|l| l.start..self.password_at().unwrap_or(l.end));
        [Some(self.database.clone()), user].into_iter().flatten()
    }

    /// Those of them that must not be shown as they are: options are encoded in them, as a field was
    /// written so.
    fn with_options(&self) -> impl Iterator<Item = Range<usize>> {
        self.names().filter(|r| decode(&self.text[r.clone()]).is_ok_and(|t| secret_of_field(&t).is_some()))
    }

    /// The options that are not known and may be the end of a password that is not encoded, their names as
    /// well: they stand after another one that may hold a password, or the login is not complete.
    fn unclear(&self) -> impl Iterator<Item = &Range<usize>> {
        let mut after = self.login.is_none();
        self.options.iter().filter(move |o| {
            let known = self.option(o);
            let unclear = after && known.is_none() && !o.is_empty();
            after |= known != Some(false) && !o.is_empty();
            unclear
        })
    }
}

/// The first colon of a login, also one that is encoded.
fn colon(login: &str) -> Option<usize> {
    login
        .char_indices()
        .find(|(i, c)| *c == ':' || login.get(*i..i + 3).is_some_and(|c| c.eq_ignore_ascii_case("%3a")))
        .map(|(i, _)| i)
}

fn is_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

/// `host`, `host:port` or `[address]:port`.
fn is_server(text: &str) -> bool {
    let (name, port) = match text.strip_prefix('[').map(|t| t.split_once(']')) {
        Some(Some((ip, port))) => match ip.split('%').next().unwrap_or_default().parse::<std::net::Ipv6Addr>() {
            Ok(_) => ("", port),
            Err(_) => return false,
        },
        Some(None) => return false,
        None => text.find(':').map_or((text, ""), |i| text.split_at(i)),
    };
    name.chars().all(|c| c.is_alphanumeric() || "-._~%".contains(c))
        && (port.is_empty() || port.strip_prefix(':').is_some_and(|p| p.parse::<u16>().is_ok()))
}

/// The value of `host` is a name, an address or the folder of a socket (`@`: one without a file), and
/// nothing else can be in it.
fn is_host(value: &str) -> bool {
    let v = value.strip_prefix('@').unwrap_or(value);
    v.chars().all(|c| c.is_alphanumeric() || "-._~%:/".contains(c)) && !v.contains("://")
}

/// PostgreSQL's library takes `host` for the folder of a socket: it begins with a slash, on a system with
/// sockets. No name server is asked for it, so it may have any character, such as a space or an at sign, but
/// no option with a password.
pub fn is_socket_folder(host: &str) -> bool {
    cfg!(unix) && host.starts_with('/') && secret_of_field(host).is_none()
}

/// The pairs of a `key=value` string that is read for certain.
fn pairs(text: &str) -> Option<Vec<ConninfoPair>> {
    let all = conninfo(text)?;
    let known = |p: &ConninfoPair| match p.key.as_str() {
        "host" | "hostaddr" => p.value.split(',').all(is_host),
        "port" => p.value.split(',').all(|p| p.is_empty() || p.parse::<u16>().is_ok()),
        key => {
            let options = p.value.contains(';') || after_a_password_key(&p.value).is_some();
            is_key(key) && (holds_password(key) == Some(true) || !options)
        }
    };
    (!all.is_empty() && all.iter().all(known)).then_some(all)
}

/// Whether every part of connection string `text` is known for certain, so that an error may name one.
pub fn certain(text: &str) -> bool {
    match url(text) {
        Some(u) => u.certain(),
        None => pairs(text).is_some_and(|all| {
            // After a password, a pair that is not known can be the end of it, with a space before.
            let mut rest = all.iter().skip_while(|p| holds_password(&p.key) == Some(false)).skip(1);
            rest.all(|p| holds_password(&p.key).is_some())
        }),
    }
}

/// Where connection string `text` leads to. `None` when it is not known for certain: then nothing of it
/// may be shown.
pub fn address(text: &str) -> Option<Address> {
    let text = text.trim();
    if let Some(u) = url(text) {
        if !u.certain() {
            return None;
        }
        // With several servers it is not one that is parsed: as written then.
        let hosts = match parse(text) {
            Ok(d) => host_port(&d.host, d.port),
            Err(_) => text[u.hosts.clone()].to_string(),
        };
        let of = |key: &str| url_params(text)?.into_iter().find(|(k, _)| k == key).map(|(_, v)| v);
        return Some(Address {
            hosts,
            database: decode(&text[u.database.clone()]).ok()?,
            sslmode: of("sslmode").unwrap_or_default(),
        });
    }
    let all = pairs(text)?;
    let of = |key: &str| all.iter().rev().find(|p| p.key == key).map_or("", |p| p.value.as_str());
    let ports: Vec<&str> = of("port").split(',').collect();
    let hosts = [of("host"), of("hostaddr")].into_iter().find(|h| !h.is_empty()).unwrap_or("");
    let one = |(i, h): (usize, &str)| {
        let port = ports.get(i).or(ports.last().filter(|_| ports.len() == 1)).and_then(|p| p.parse().ok());
        host_port(h, port)
    };
    Some(Address {
        hosts: hosts.split(',').enumerate().map(one).collect::<Vec<_>>().join(","),
        database: of("dbname").to_string(),
        sslmode: of("sslmode").to_string(),
    })
}

/// Connection string `text` for the user to see, without its passwords. `None` when it is not known for
/// certain ([`certain`]), or not to everyone who reads it: the server shown is the one that is used. Nor with
/// an option that is not known here: that may be a password.
pub fn without_passwords(text: &str) -> Option<String> {
    let text = text.trim();
    if !certain(text) || misread(text, Reader::Own) || misread(text, Reader::Library) {
        return None;
    }
    let Some(u) = url(text) else {
        let mut out = Vec::new();
        for p in pairs(text)? {
            if !holds_password(&p.key)? {
                out.push(format!("{}={:?}", p.key, p.value));
            }
        }
        return Some(out.join(" "));
    };
    let mut out = text[..text.find("://")? + 3].to_string();
    if let Some(login) = &u.login {
        let user = login.start..u.password_at().unwrap_or(login.end);
        // One that is encoded is the user's own to every reader, or a password that was pasted with it.
        if text[user.end..].starts_with('%') {
            return None;
        }
        out.push_str(&text[user]);
        out.push('@');
    }
    out.push_str(&text[u.hosts.start..u.database.end]);
    let mut before = ' ';
    for o in u.options.iter().filter(|o| !o.is_empty()) {
        if !u.option(o)? {
            out.push(before);
            out.push_str(&text[o.clone()]);
            before = '&';
        }
    }
    Some(out)
}

/// `host:port`, an IPv6 address in brackets.
pub fn host_port(host: &str, port: Option<u16>) -> String {
    // The folder of a socket is no address.
    let host = if host.contains(':') && !host.starts_with('/') { format!("[{host}]") } else { host.to_string() };
    port.map_or(host.clone(), |p| format!("{host}:{p}"))
}

/// The byte ranges of connection string `text` that must not be shown, in order: every place that holds a
/// password, or may. Also while it is typed.
pub fn secrets(text: &str) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = match url(text) {
        Some(u) => of_url(&u),
        None => of_pairs(text),
    };
    if !certain(text) {
        // Whatever the form is, what follows the name of a password is one.
        out.extend(after_a_password_key(text).map(|from| (from, text.len())));
    }
    out.retain(|(from, to)| from < to);
    out.sort_unstable();
    // Each place once.
    out.dedup_by(|next, last| {
        let joined = next.0 <= last.1;
        if joined {
            last.1 = last.1.max(next.1);
        }
        joined
    });
    out
}

fn of_url(u: &Url<'_>) -> Vec<(usize, usize)> {
    let mut out: Vec<_> = u.unclear().map(|o| (o.start, o.end)).collect();
    let value = |o: &Range<usize>| {
        let (key, _) = u.text[o.clone()].split_once('=')?;
        (u.option(o) != Some(false)).then_some((o.start + key.len() + 1, o.end))
    };
    out.extend(u.options.iter().filter_map(value));
    out.extend(u.with_options().map(|r| (r.start, r.end)));
    if u.certain() {
        out.extend(u.password_at().zip(u.login.as_ref()).map(|(i, l)| (i + 1, l.end)));
        return out;
    }
    // From where the password may begin to the last at sign, or to the end when there is none after it.
    let from = u.login.as_ref().map_or(u.hosts.start, |l| l.start);
    let rest = &u.text[from..];
    // Options as other programs write them, `;password=...`: an at sign further on is the password's then.
    if let Some(end) = rest.find([';', '#']) {
        let start = colon(rest).map_or(end, |i| i.min(end));
        out.push((from + start + 1, u.text.len()));
        return out;
    }
    match rest.rfind('@') {
        Some(at) => out.push((colon(&rest[..at]).map_or(from, |i| from + i + 1), from + at)),
        None => out.push((colon(rest).map_or(u.text.len(), |i| from + i + 1), u.text.len())),
    }
    out
}

fn of_pairs(text: &str) -> Vec<(usize, usize)> {
    // As far as it is a list of pairs.
    let mut ends: Vec<usize> = text.char_indices().map(|(i, _)| i).chain([text.len()]).collect();
    ends.reverse();
    let read = ends.into_iter().find_map(|end| {
        let at_a_gap = end == text.len() || text[end..].starts_with(char::is_whitespace);
        let all = conninfo(&text[..end]).filter(|_| at_a_gap)?;
        all.iter().all(|p| is_key(&p.key)).then_some((all, end))
    });
    let (all, end) = read.unwrap_or_default();
    let mut out = Vec::new();
    let mut after_password = false;
    for p in &all {
        // The end of a password with a space in it looks like one more pair.
        if after_password && holds_password(&p.key).is_none() {
            out.push((p.span.start, p.span.end));
            continue;
        }
        if holds_password(&p.key) != Some(false) || pairs(&text[p.span.clone()]).is_none() {
            let value = text[p.span.clone()].find('=').map_or(p.span.start, |i| p.span.start + i + 1);
            out.push((value, p.span.end));
            after_password = true;
        }
    }
    let rest = &text[end..];
    let key = rest.split('=').next().unwrap_or_default().trim();
    if rest.contains('=') && is_key(key) && holds_password(key) == Some(false) && !after_password && !rest.contains(';')
    {
        return out;
    }
    if after_password {
        // A password with a space in it, or what follows one that is not closed.
        out.push((end, text.len()));
    } else if let (true, Some(i)) = (is_key(key), rest.find('=')) {
        out.push((end + i + 1, text.len()));
    } else if end > 0 && rest.contains('@') {
        out.push((end, text.len()));
    } else if let Some(i) = colon(rest).into_iter().chain(rest.find(['=', ';', '@'])).min() {
        // Neither of the two forms, such as a scheme with one slash, or `Data Source=...;Password=...`: all
        // but how it begins.
        let slashes = rest[i + 1..].bytes().take_while(|b| *b == b'/').count();
        out.push((end + i + 1 + slashes, text.len()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PW: &str = "zzMARK";

    /// Every way that a password is written, encoded or not, in each form of a connection string.
    fn all() -> Vec<String> {
        let mut out = Vec::new();
        for pw in [
            "zzMARK",
            "a/zzMARK",
            "a?zzMARK",
            "a@zzMARK",
            "a:zzMARK",
            "a%zzMARK",
            "1/zzMARK",
            "1?zzMARK",
            "1/zz@zzMARK",
            "1?k=zzMARK&zzMARK=1",
            "a,zzMARK",
            "a zzMARK",
            "%2FzzMARK",
            "a#zzMARK",
            "é/zzMARK",
            "a[zzMARK]",
        ] {
            for scheme in ["postgres", "postgresql", "mysql", "mariadb", "sqlserver", "mssql", "Redis"] {
                for hosts in ["h", "h:1", "h1,h2:2", "[::1]:5"] {
                    for rest in ["", "/d", "/d?application_name=x", "?sslmode=require"] {
                        out.push(format!("{scheme}://u:{pw}@{hosts}{rest}"));
                        out.push(format!("{scheme}://u%3A{pw}@{hosts}{rest}"));
                        out.push(format!("{scheme}://:{pw}@{hosts}{rest}"));
                    }
                }
                for key in ["password", "PASSWORD", "pass%77ord", "sslpassword", "passwd", "pwd", "passfile", "later"] {
                    out.push(format!("{scheme}://u@h:1/d?{key}={pw}"));
                    out.push(format!("{scheme}://u@h:1/d?sslmode=require&{key}={pw}&application_name=x"));
                }
            }
            for key in ["password", "PASSWORD", "sslpassword", "passfile", "later"] {
                out.push(format!("host=h {key}={pw} dbname=d"));
                out.push(format!("{key}={pw}"));
                out.push(format!("host=h {key} = '{pw}' dbname=d"));
                out.push(format!("host=h {key}='{pw}"));
            }
            out.push(format!("sqlserver:/sa:{pw}@h/d?encrypt=true"));
            out.push(format!("host=u:{pw}@h dbname=d"));
            out.push(format!("u:{pw}@h/d"));
            for rest in [
                ";password=",
                "/d;password=",
                ":1/d;pwd=",
                "/d#",
                "?encrypt=true;password=",
                "/d?application_name=x;pwd=",
            ] {
                out.push(format!("sqlserver://h{rest}{pw}"));
                out.push(format!("sqlserver://u@h{rest}{pw}"));
                out.push(format!("jdbc:sqlserver://h{rest}{pw}"));
                out.push(format!("jdbc:sqlserver://h:1;databaseName=d;user=sa{rest}{pw};encrypt=true"));
            }
            for key in ["Password", "PWD", "password"] {
                out.push(format!("Server=h,1;Database=d;User Id=sa;{key}={pw};"));
                out.push(format!("Data Source=h;User=sa;{key}={pw}"));
                out.push(format!("User Id=sa;{key}={pw};Server=h"));
                out.push(format!("Host=h;Username=u;{key}={pw};Database=d"));
                out.push(format!("host='h;{key}={pw}"));
                out.push(format!("jdbc:postgresql://h:1/d?user=u&{key}={pw}"));
            }
            out.push(format!("host=h;password={pw}"));
            out.push(format!("host=h dbname=d;password={pw}"));
            out.push(format!("host=h password=x {pw}=1 dbname=d"));
        }
        out
    }

    fn hidden(text: &str) -> String {
        let mut out = String::new();
        for (i, c) in text.char_indices() {
            if !secrets(text).iter().any(|(from, to)| (*from..*to).contains(&i)) {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn no_form_of_a_password_is_shown() {
        for text in all() {
            assert!(!hidden(&text).contains(PW), "{text}: {}", hidden(&text));
            let address = address(&text);
            assert!(!format!("{address:?}").contains(PW), "{text}: {address:?}");
        }
    }

    /// What is typed is not shown before the at sign comes that ends it.
    #[test]
    fn a_password_is_hidden_while_it_is_typed() {
        for text in ["postgres://u:zzMARK@h/d", "sqlserver://u:zz/MARK@h/d", "host=h password=zzMARK dbname=d"] {
            for (i, _) in text.char_indices().filter(|(i, _)| *i > text.find("zz").unwrap()) {
                assert!(!hidden(&text[..i]).contains('z'), "{}", &text[..i]);
            }
        }
    }

    #[test]
    fn options_that_were_pasted_into_a_field_are_hidden() {
        for text in ["h;user=sa;password=zzMARK", "d;PWD=zzMARK", "h; Password = zz;MARK", "h Pwd=zzMARK"] {
            let (from, to) = secret_of_field(text).unwrap();
            assert!(!text[..from].contains("zz") && to == text.len(), "{text}");
        }
        let text = "sqlserver://sa@h:1/d%3BPwd%3DzzMARK";
        assert!(address(text).is_none() && !hidden(text).contains(PW), "{}", hidden(text));
        assert_eq!(secret_of_field("password=x"), Some((9, 10)));
        for text in ["ssh://me:zzMARK@h:22", "me:zzMARK@h", "sqlserver://h;password=zzMARK", "h;pwd=zzMARK"] {
            assert!(misread_server(text), "{text}");
            let all = secrets_of_server(text);
            let shown = |i: usize| !all.iter().any(|(from, to)| (*from..*to).contains(&i));
            let shown: String = text.char_indices().filter(|(i, _)| shown(*i)).map(|(_, c)| c).collect();
            assert!(!shown.contains(PW), "{text}: {shown}");
        }
        for text in ["h", "::1", "fe80::1%en0", "/run/postgresql", "@abstract", "a,b", ""] {
            assert!(!misread_server(text) && secrets_of_server(text).is_empty(), "{text}");
        }
        for text in ["h", "me@corp", "pwd", "a;b", "a;b=c", "x;"] {
            assert_eq!(secret_of_field(text), None, "{text}");
        }
    }

    fn reader(text: &str) -> Reader {
        if text.starts_with("postgres") { Reader::Library } else { Reader::Own }
    }

    #[test]
    fn a_server_with_something_else_in_its_name_is_misread() {
        for text in [
            "sqlserver://h;user=sa;password=x",
            "sqlserver://h;password=a@b",
            "postgres://u:a@b@h/d?application_name=x",
            "postgres://u@corp:p@h/d?application_name=x",
            "mysql://u:1/b@h/d",
            "mysql://u:me@mail.example/1@h/d",
            "postgres://h/d?password=me@mail.example",
            "sqlserver://h;user=u;password=me@mail.example",
            "host=h;password=x dbname=d",
        ] {
            assert!(misread(text, reader(text)), "{text}");
        }
        for text in [
            "postgres://u:p%40w@a:1,b/d?application_name=x",
            "postgres://%2Frun%2Fpostgresql/d",
            "postgres:///d",
            "sqlserver://u:p;w@h/d",
            "mysql://u:p#w@[::1]:5/d",
            "postgres://db_1.example-x/d",
            "host=/run/postgresql user=u@corp password=a;b",
            "host=a,b port=1,2",
            "user=u",
            "mysql://u:p@10.0.0.7:5/a@b",
            "mysql://u:p@localhost/a@b",
            // Only PostgreSQL's library takes the first at sign.
            "mysql://u:a@b@h/d",
            "sqlserver://u@corp:p@h/d",
            // Only the database's own server gets to see its name.
            "sqlserver://h:1/d;password=x",
            "sqlserver://sa@h/d%3Bpwd%3Dx",
            "postgres://a%3Bb:p@h/pwd%3Dx?application_name=x",
            "mysql://u@h/a;b",
            "mysql://u@h/a#b",
            "host=h dbname=a;b",
            "host=h dbname=d;password=x",
        ] {
            assert!(!misread(text, reader(text)), "{text}");
        }
        assert_eq!(secret_of_user("me:zz"), Some((3, 5)));
        assert_eq!((secret_of_user("me@corp"), secret_of_user("me:")), (None, None));
    }

    #[test]
    fn what_is_certain_is_shown() {
        let shown = |t: &str| address(t).map(|a| (a.hosts, a.database, a.sslmode));
        let of = |h: &str, d: &str, s: &str| Some((h.to_string(), d.to_string(), s.to_string()));
        assert_eq!(shown("postgres://u:p%2Fw@[::1]:5/db?sslmode=require&x=1"), of("[::1]:5", "db", "require"));
        assert_eq!(shown("postgres://u:pw@a:1,b/d%20e"), of("a:1,b", "d e", ""));
        assert_eq!(shown("mssql://sa:pw@h/d?encrypt=true"), of("h", "d", ""));
        assert_eq!(shown("host=h port=1"), of("h:1", "", ""));
        assert_eq!(shown("host=a,b port=1,2 dbname=d password='x y'"), of("a:1,b:2", "d", ""));
        assert_eq!(shown("host=/run/postgresql dbname=d"), of("/run/postgresql", "d", ""));
        assert_eq!(hidden("postgres://u@zzMARK@h/d"), "postgres://@h/d");
        for text in ["nothing", "", "postgres://u@x@h/d", "postgres://u:1/x@h/d", "host=h password=a b"] {
            assert_eq!(shown(text), None, "{text}");
        }
        for text in [
            "postgres://u@h:5432/db?sslmode=require&application_name=x",
            "host=h port=1 dbname=d",
            "postg",
            "postgres:/",
        ] {
            assert_eq!(hidden(text), text);
        }
        assert_eq!(hidden("postgres://u:pw@h/d"), "postgres://u:@h/d");
        assert_eq!(
            hidden(" postgres://u@a,b/d?password=pw&sslmode=require"),
            " postgres://u@a,b/d?password=&sslmode=require"
        );
    }
}
