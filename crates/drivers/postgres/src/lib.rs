//! PostgreSQL driver on tokio-postgres.
//!
//! * One connection per session, by role (`SessionRole`): a *query* session per tab (user
//!   statements, portals, cancel) and one *meta* session per profile (tree + catalog), so
//!   browsing stays responsive while a long statement runs.
//! * Row-returning statements are executed through a portal inside the user's block or a
//!   transaction of their own and fetched `page_size` rows at a time with `Execute(max_rows)`;
//!   the first page is pipelined with its `BEGIN`, Bind and Describe into one round trip
//!   (`Transaction::bind_first_page` of the vendored tokio-postgres), each next page is one
//!   (`query_portal`). The user's SQL is never rewritten.
//! * Cancellation uses the protocol-level CancelRequest (`CancelToken::cancel_query`, or
//!   `cancel_query_raw` through the session's dialer: `route`). One that does not
//!   reach the server closes the session's connection, and the session says so (`link`); the
//!   statement may still run to its end there. It is sent again for a minute
//!   (`route::Cancel::send_again`).
//! * A session with a dialer (`ConnectOptions::dialer`, an SSH tunnel) reaches the server over
//!   a stream the dialer opens (`route`).
//! * TLS follows the profile's settings (`tls`: datarig-tls behind tokio-postgres's
//!   `MakeTlsConnect`), for the session's connection and its cancel requests alike; the
//!   certificate is checked against the profile's host, also through a tunnel.

mod connect;
mod engine;
mod link;
mod meta;
mod monitor;
mod query;
mod route;
mod tls;
mod values;

pub use connect::PgDriver;

/// How long a cancel request may take to reach the server before it counts as not sent, for
/// the app's test that its own last resort waits longer. Not an API.
#[doc(hidden)]
pub use route::CANCEL_DIAL;

/// The name of the savepoint counts and the allowlist's question run under, for the
/// integration tests that check none is left. Not an API.
#[doc(hidden)]
pub use query::count_savepoint;

/// The metadata session's catalog statements, for the integration tests' `EXPLAIN`s. Not an
/// API.
#[doc(hidden)]
pub mod catalog_sql {
    pub use crate::meta::order_keys::PICK as ORDER_KEY_CLASS_PICK;
    pub use crate::meta::structure::SQL as TABLE_STRUCTURE;
    pub use crate::meta::{BEGIN_READ, SCHEMA_OBJECTS};
}
