//! SQL Server driver on tiberius (vendored, `vendor/tiberius`).
//!
//! The driver ([`MssqlDriver`]) connects (`connect`: the stream, TLS by the profile's mode, the
//! SQL login, what the server is, the session's options) and runs nothing yet: the sessions'
//! statements follow. A read-only profile does not connect.
//!
//! * TDS 7.x carries the TLS handshake inside its PRELOGIN packets, so the handshake is
//!   tiberius's, run with the rustls configuration and server name of a `datarig_tls::Connector`
//!   (the profile's mode decides what is checked of the certificate, as for the other engines).
//! * The PRELOGIN asks for the encryption the mode needs, and a server's answer that does not
//!   give it fails the connection.

mod connect;
mod driver;
mod engine;
mod target;
pub mod tls;

pub use driver::MssqlDriver;
