//! SQL Server driver on tiberius (vendored, `vendor/tiberius`).
//!
//! The driver ([`MssqlDriver`]) connects (`connect`: the stream, TLS by the profile's mode, the
//! SQL login, what the server is, the session's options), and a query session runs statements
//! (`query`), cancels them and follows the transaction the server reports (`session`), its
//! values written as the server writes them (`values`); a metadata session reads the schema
//! tree, the key metadata, a table's structure and an object's DDL from the catalogue (`meta`);
//! a monitor session reads what the server says about its sessions and its load (`monitor`).
//! A read-only profile does not connect.
//!
//! * TDS 7.x carries the TLS handshake inside its PRELOGIN packets, so the handshake is
//!   tiberius's, run with the rustls configuration and server name of a `datarig_tls::Connector`
//!   (the profile's mode decides what is checked of the certificate, as for the other engines).
//! * The PRELOGIN asks for the encryption the mode needs, and a server's answer that does not
//!   give it fails the connection.

mod apply;
mod connect;
mod driver;
mod engine;
mod import;
mod meta;
mod monitor;
mod origins;
mod own;
mod query;
mod read_only;
mod session;
mod target;
pub mod tls;
mod values;
mod wire;

pub use driver::MssqlDriver;
