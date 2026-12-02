//! SQL Server driver on tiberius (vendored, `vendor/tiberius`).
//!
//! The driver ([`MssqlDriver`]) refuses every connection so far: only the TLS glue is here
//! (`tls`), and the sessions follow.
//!
//! * TDS 7.x carries the TLS handshake inside its PRELOGIN packets, so the handshake is
//!   tiberius's, run with the rustls configuration and server name of a `datarig_tls::Connector`
//!   (the profile's mode decides what is checked of the certificate, as for the other engines).
//! * The PRELOGIN asks for the encryption the mode needs, and a server's answer that does not
//!   give it fails the connection.

mod driver;
mod engine;
pub mod tls;

pub use driver::MssqlDriver;
