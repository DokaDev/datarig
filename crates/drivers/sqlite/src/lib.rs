//! SQLite driver on rusqlite, with the SQLite library compiled in (`bundled`): one SQLite version
//! on every OS and no system library.
//!
//! Only the file opening is here so far (`open`); the driver itself follows, and nothing in the
//! app links this crate yet.
//!
//! * A profile is one existing file, named by an absolute path: never created, never a URI name
//!   (the bundled build reads `file:` names as URIs whatever the open flags say).
//! * No other database is ever reachable through the connection: `ATTACH` and `DETACH` are
//!   refused by the authorizer and no database may be attached (`SQLITE_LIMIT_ATTACHED` 0).
//! * No extension is ever loaded: rusqlite is built without `load_extension` and the authorizer
//!   refuses the SQL function.
//! * A read-only profile is read-only twice: the file opened read-only, and `query_only` on,
//!   which no statement may turn off.

pub mod open;
