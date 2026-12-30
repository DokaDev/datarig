//! Reading a connection string in its parts.

use super::{ConninfoPair, conninfo, decode, parse, url_params};
use std::ops::Range;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Address {
    pub hosts: String,
    pub database: String,
    pub sslmode: String,
}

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

const PASSWORDS: [&str; 6] = ["password", "sslpassword", "passwd", "pwd", "pass", "passfile"];

pub fn known_options() -> impl Iterator<Item = &'static str> {
    PLAIN.into_iter().chain(PASSWORDS)
}

pub fn holds_password(key: &str) -> Option<bool> {
    let is = |k: &&str| k.eq_ignore_ascii_case(key);
    if PASSWORDS.iter().any(is) { Some(true) } else { PLAIN.iter().any(is).then_some(false) }
}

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

const ENDS: [char; 3] = ['@', ';', '#'];

pub fn misread_server(text: &str) -> bool {
    text.contains("://")
        || text.rfind('@').is_some_and(|i| i > 0)
        || text.contains(';')
        || secret_of_field(text).is_some()
}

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

fn lists_options(text: &str) -> bool {
    let server = text.split('?').next().unwrap_or_default().split([';', '&']).skip(1);
    let mut all = server.chain(text.split_once(';').map_or("", |(_, o)| o).split([';', '&']));
    all.any(|o| o.split_once('=').is_some_and(|(k, _)| holds_password(k.trim()) == Some(true)))
}

pub fn secret_of_field(text: &str) -> Option<(usize, usize)> {
    let options = text.find([';', '&']).filter(|_| lists_options(text)).map(|i| i + 1);
    let from = options.into_iter().chain(after_a_password_key(text)).min();
    from.filter(|i| *i < text.len()).map(|i| (i, text.len()))
}

pub fn secret_of_user(text: &str) -> Option<(usize, usize)> {
    let from = text.find(':').map(|i| i + 1).into_iter().chain(secret_of_field(text).map(|(i, _)| i)).min();
    from.filter(|i| *i < text.len()).map(|i| (i, text.len()))
}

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
            let options = text[hosts.end..].find('?').map_or(text.len(), |i| hosts.end + i);
            let later = text[hosts.end..options].contains('@')
                || u.options.iter().any(|o| {
                    let first = o.start < hosts.end;
                    !first && text[o.clone()].contains('@') && (hosts.start == start || u.option(o) != Some(false))
                });
            !servers.split(',').all(is_server)
                || (later
                    || lists_options(&text[..hosts.start])
                    || after_a_password_key(&text[..hosts.start]).is_some())
                    && !servers.split(',').all(is_no_password)
        }
        None => conninfo(text).is_some_and(|all| {
            let named = |p: &&ConninfoPair| matches!(p.key.as_str(), "host" | "hostaddr");
            let mut hosts = all.iter().filter(named);
            hosts.any(|p| secret_of_field(&p.value).is_some() || pairs(&text[p.span.clone()]).is_none())
        }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    Own,
    Library,
}

fn is_no_password(server: &str) -> bool {
    let name = server.rsplit_once(':').map_or(server, |(name, _)| name);
    server.starts_with('[') || name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::Ipv4Addr>().is_ok()
}

pub fn splits(text: &str) -> bool {
    url(text).is_some_and(|u| !misread(text, Reader::Own) && u.options.iter().all(|o| u.is_option(o)))
}

struct Url<'a> {
    text: &'a str,
    login: Option<Range<usize>>,
    hosts: Range<usize>,
    database: Range<usize>,
    options: Vec<Range<usize>>,
}

fn url(text: &str) -> Option<Url<'_>> {
    let scheme = text.find("://")?;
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
    fn password_at(&self) -> Option<usize> {
        let login = self.login.clone()?;
        colon(&self.text[login.clone()]).map(|i| login.start + i)
    }

    fn option(&self, o: &Range<usize>) -> Option<bool> {
        let key = self.text[o.clone()].split('=').next().unwrap_or_default();
        decode(key).ok().and_then(|k| holds_password(&k))
    }

    fn certain(&self) -> bool {
        self.well_written() && self.with_options().next().is_none()
    }

    fn well_written(&self) -> bool {
        let hosts = &self.text[self.hosts.clone()];
        let user = self.login.as_ref().map_or("", |l| &self.text[l.start..self.password_at().unwrap_or(l.end)]);
        !user.contains(ENDS)
            && !lists_options(self.text)
            && hosts.split(',').all(is_server)
            && self.text[self.hosts.end..self.options.first().map_or(self.text.len(), |o| o.start)].find(ENDS).is_none()
            && decode(&self.text[self.database.clone()]).is_ok()
            && self.options.iter().all(|o| self.is_option(o))
            && self.unclear().next().is_none()
    }

    fn is_option(&self, o: &Range<usize>) -> bool {
        let o = &self.text[o.clone()];
        let (key, value) = o.split_once('=').unwrap_or((o, ""));
        after_a_password_key(value).is_none()
            && !o.contains(ENDS)
            && decode(key).is_ok_and(|k| k.is_empty() || is_key(&k))
            && decode(o).is_ok()
    }

    fn names(&self) -> impl Iterator<Item = Range<usize>> {
        let user = self.login.as_ref().map(|l| l.start..self.password_at().unwrap_or(l.end));
        [Some(self.database.clone()), user].into_iter().flatten()
    }

    fn with_options(&self) -> impl Iterator<Item = Range<usize>> {
        self.names().filter(|r| decode(&self.text[r.clone()]).is_ok_and(|t| secret_of_field(&t).is_some()))
    }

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

fn colon(login: &str) -> Option<usize> {
    login
        .char_indices()
        .find(|(i, c)| *c == ':' || login.get(*i..i + 3).is_some_and(|c| c.eq_ignore_ascii_case("%3a")))
        .map(|(i, _)| i)
}

fn is_key(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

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

fn pairs(text: &str) -> Option<Vec<ConninfoPair>> {
    let all = conninfo(text)?;
    let host = |v: &str| {
        let v = v.strip_prefix('@').unwrap_or(v);
        v.chars().all(|c| c.is_alphanumeric() || "-._~%:/".contains(c)) && !v.contains("://")
    };
    let known = |p: &ConninfoPair| match p.key.as_str() {
        "host" | "hostaddr" => p.value.split(',').all(host),
        "port" => p.value.split(',').all(|p| p.is_empty() || p.parse::<u16>().is_ok()),
        key => {
            let options = p.value.contains(';') || after_a_password_key(&p.value).is_some();
            is_key(key) && (holds_password(key) == Some(true) || !options)
        }
    };
    (!all.is_empty() && all.iter().all(known)).then_some(all)
}

pub fn certain(text: &str) -> bool {
    match url(text) {
        Some(u) => u.certain(),
        None => pairs(text).is_some_and(|all| {
            let mut rest = all.iter().skip_while(|p| holds_password(&p.key) == Some(false)).skip(1);
            rest.all(|p| holds_password(&p.key).is_some())
        }),
    }
}

pub fn address(text: &str) -> Option<Address> {
    let text = text.trim();
    if let Some(u) = url(text) {
        if !u.certain() {
            return None;
        }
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

pub fn host_port(host: &str, port: Option<u16>) -> String {
    let host = if host.contains(':') && !host.starts_with('/') { format!("[{host}]") } else { host.to_string() };
    port.map_or(host.clone(), |p| format!("{host}:{p}"))
}

pub fn secrets(text: &str) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = match url(text) {
        Some(u) => of_url(&u),
        None => of_pairs(text),
    };
    if !certain(text) {
        out.extend(after_a_password_key(text).map(|from| (from, text.len())));
    }
    out.retain(|(from, to)| from < to);
    out.sort_unstable();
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
    let from = u.login.as_ref().map_or(u.hosts.start, |l| l.start);
    let rest = &u.text[from..];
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
        out.push((end, text.len()));
    } else if let (true, Some(i)) = (is_key(key), rest.find('=')) {
        out.push((end + i + 1, text.len()));
    } else if end > 0 && rest.contains('@') {
        out.push((end, text.len()));
    } else if let Some(i) = colon(rest).into_iter().chain(rest.find(['=', ';', '@'])).min() {
        let slashes = rest[i + 1..].bytes().take_while(|b| *b == b'/').count();
        out.push((end + i + 1 + slashes, text.len()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_read_in_its_parts() {
        for (text, hosts, database, sslmode) in [
            ("postgres://me@db.example/shop", "db.example", "shop", ""),
            ("postgres://me@db.example:5433/shop?sslmode=require", "db.example:5433", "shop", "require"),
            ("postgres://me@one,two:5433/shop", "one,two:5433", "shop", ""),
            ("mysql://me@[::1]:3306/shop", "[::1]:3306", "shop", ""),
            ("sqlserver://me@db.example/shop", "db.example", "shop", ""),
            ("host=db.example port=5432 dbname=shop user=me", "db.example:5432", "shop", ""),
        ] {
            let read = Address { hosts: hosts.into(), database: database.into(), sslmode: sslmode.into() };
            assert_eq!(address(text), Some(read), "{text}");
            assert!(certain(text) && !misread(text, Reader::Own) && !misread(text, Reader::Library), "{text}");
        }
    }

    #[test]
    fn encoded_characters_are_read_as_what_they_stand_for() {
        assert_eq!(address("mysql://me@db.example/a%40b").map(|a| a.database), Some("a@b".into()));
        assert_eq!(decode_lossy("a%2Fb%3Fc%3Dd"), "a/b?c=d");
    }
}
