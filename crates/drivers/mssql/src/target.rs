//! Where a session goes: the server, the login and the database of a profile, and the stream
//! to the server, directly or through the profile's tunnel.

use datarig_core::driver::DbError;
use datarig_core::fault::{Fault, FaultKind};
use datarig_core::profile::ConnectionConfig;
use datarig_core::profile::dsn::{self, Scheme};
use datarig_core::tls::TlsSettings;
use datarig_core::transport::{BoxedStream, DialError, DialerRef};
use socket2::{SockRef, TcpKeepalive};
use std::time::Duration;

/// The server, the login and the database of a profile, and its TLS settings.
#[derive(Clone, Debug)]
pub(crate) struct Target {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) user: String,
    pub(crate) password: String,
    /// The profile's database; empty: the login's default database.
    pub(crate) database: String,
    pub(crate) tls: TlsSettings,
}

impl Target {
    /// The target of `cfg`: its `sqlserver://` (or `mssql://`) URL, else its fields. A URL takes
    /// no parameters: the TLS settings are the profile's fields.
    pub(crate) fn of(cfg: &ConnectionConfig) -> Result<Self, DbError> {
        let settings = |why: String| DbError::Settings(Fault::other(why));
        if cfg.misread_address() {
            return Err(DbError::Settings(Fault::other(datarig_core::profile::MISREAD_ADDRESS)));
        }
        let tls = cfg.tls().map_err(DbError::Tls)?;
        match &cfg.dsn {
            Some(text) => {
                // The parser's error may quote a piece of the URL, a password among them.
                let d = dsn::parse(text).map_err(|_| settings("not a sqlserver:// URL".to_string()))?;
                if d.scheme != Scheme::SqlServer {
                    return Err(settings("not a sqlserver:// URL".to_string()));
                }
                if !d.params.is_empty() {
                    return Err(settings("a sqlserver:// URL takes no parameters".to_string()));
                }
                // The password the app resolved for the profile, else the URL's own.
                let password =
                    if cfg.password.is_empty() { d.password.unwrap_or_default() } else { cfg.password.clone() };
                let host = if d.host.is_empty() { "localhost".to_string() } else { d.host };
                Ok(Self {
                    host,
                    port: d.port.unwrap_or(Scheme::SqlServer.default_port()),
                    user: d.user,
                    password,
                    database: d.database,
                    tls,
                })
            }
            None => Ok(Self {
                host: cfg.host.clone(),
                port: cfg.port,
                user: cfg.user.clone(),
                password: cfg.password.clone(),
                database: cfg.database.clone(),
                tls,
            }),
        }
    }

    /// A new stream to the server within `timeout`: through `dialer` (as the far end of its
    /// transport sees the host), else a TCP connection of its own.
    pub(crate) async fn dial(&self, dialer: Option<&DialerRef>, timeout: Duration) -> Result<BoxedStream, DbError> {
        match dialer {
            Some(dialer) => match tokio::time::timeout(timeout, dialer.dial(&self.host, self.port)).await {
                Ok(Ok(stream)) => Ok(stream),
                Ok(Err(e)) => Err(DbError::Transport(e)),
                Err(_) => Err(DbError::Transport(DialError::Timeout(timeout))),
            },
            None => {
                let connect = tokio::net::TcpStream::connect((self.host.as_str(), self.port));
                match tokio::time::timeout(timeout, connect).await {
                    Ok(Ok(s)) => {
                        let _ = s.set_nodelay(true);
                        let _ = keep_alive(&s);
                        Ok(Box::new(s) as BoxedStream)
                    }
                    Ok(Err(e)) => Err(DbError::Connection(io_fault(&e))),
                    Err(_) => Err(DbError::Connection(Fault::new(
                        FaultKind::Io(std::io::ErrorKind::TimedOut),
                        format!("no connection to {}:{} within {timeout:?}", self.host, self.port),
                    ))),
                }
            }
        }
    }
}

/// How a server that is gone without a word (its machine or the network between) is noticed while an
/// answer is waited for as long as it takes: the system asks for a sign of life after a minute without
/// traffic, then every 15 seconds, and ends the connection when 8 in a row stay unanswered (3 minutes in
/// all). A server that works or waits for a lock answers them without the statement's doing. Through an
/// SSH tunnel the tunnel's own keepalive does it.
fn keep_alive(s: &tokio::net::TcpStream) -> std::io::Result<()> {
    let asks =
        TcpKeepalive::new().with_time(Duration::from_secs(60)).with_interval(Duration::from_secs(15)).with_retries(8);
    SockRef::from(s).set_tcp_keepalive(&asks)
}

/// An io error as a fault: a host name that did not resolve, else its kind.
fn io_fault(e: &std::io::Error) -> Fault {
    let kind = if lookup_failed(e) { FaultKind::HostNotFound } else { FaultKind::Io(e.kind()) };
    Fault::new(kind, e.to_string())
}

/// Whether `io` is a failed name lookup (getaddrinfo). The standard library reports one only in
/// words on Unix, and on Windows as the lookup's own Windows Sockets code: WSAHOST_NOT_FOUND,
/// WSATRY_AGAIN, WSANO_RECOVERY or WSANO_DATA (11001 to 11004), which nothing but a lookup
/// returns.
fn lookup_failed(io: &std::io::Error) -> bool {
    if cfg!(windows) {
        matches!(io.raw_os_error(), Some(11001..=11004))
    } else {
        io.to_string().starts_with("failed to lookup address information")
    }
}

#[cfg(test)]
mod tests;
