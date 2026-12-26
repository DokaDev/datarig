//! SQLite driver on rusqlite, with the SQLite library compiled in (`bundled`): one SQLite version
//! on every OS and no system library.
//!
//! A session is a thread of its own with one connection to the profile's file ([`SqliteDriver`]).
//!
//! * A profile is one existing file, named by an absolute path: never created, never a URI name
//!   (the bundled build reads `file:` names as URIs whatever the open flags say).
//! * No other database is ever reachable through the connection: `ATTACH` and `DETACH` are
//!   refused by the authorizer and no database may be attached (`SQLITE_LIMIT_ATTACHED` 0).
//! * No extension is ever loaded: rusqlite is built without `load_extension` and the authorizer
//!   refuses the SQL function.
//! * A read-only profile is read-only twice: the file opened read-only, and `query_only` on,
//!   which no statement may turn off.

mod apply;
mod busy;
mod closing;
mod driver;
mod engine;
mod errors;
mod import;
mod manual;
mod meta;
pub mod open;
mod own;
mod query;
mod session;
mod values;

pub use closing::{Closed, wait_closed};
pub use driver::SqliteDriver;
pub use session::OWN_READS_WAIT;
#[doc(hidden)]
pub use session::hold_first_meta_read;
