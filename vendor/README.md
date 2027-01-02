# Vendored crates

## tokio-postgres 0.7.18

| | |
|---|---|
| Upstream | [`tokio-postgres`](https://crates.io/crates/tokio-postgres) 0.7.18 from crates.io, part of [sfackler/rust-postgres](https://github.com/sfackler/rust-postgres) |
| License | MIT OR Apache-2.0 (`tokio-postgres/LICENSE-MIT`, `tokio-postgres/LICENSE-APACHE`) |
| Package checksum | sha256 `a528f7d280f6d5b9cd149635c8705b0dd049754bc67d81d31fa25169a93809d3` (the crates.io index `cksum` of the `.crate` file) |
| Upstream commit | `f1cb6ec0d5766b136cbd68f3010d64142a5daa66`, path `tokio-postgres` (`tokio-postgres/.cargo_vcs_info.json`, as published) |
| Used through | `[patch.crates-io]` in `Cargo.toml`; the workspace `exclude`s `vendor`, so its lints and tests do not run here |

### Why it is vendored

tokio-postgres always binds a portal with one result format code, `1` (binary), for every
column, and does not let a caller choose. datarig's query session needs PostgreSQL's own text
output for the types it does not decode from binary (ranges, multiranges, geometry, bit strings,
text search, `money`, `"char"`, `reg*`, enums, composites, extension and unknown types), so that
the grid, every copy format and a copied `INSERT` show and round-trip those values exactly. The
driver picks a format per column (`crates/drivers/postgres/src/query.rs`, `format_code`) and
binds with it.

Upstream has no API for this in 0.7.18: the format is hard-coded (`Some(1)` in
`query::encode_bind_raw`), `InnerClient` is `pub(crate)`, and the simple-query path returns
names only, without types. The upstream pull request that adds text result formats,
[sfackler/rust-postgres#961](https://github.com/sfackler/rust-postgres/pull/961) ("Add text
format result support", open since 2023-11), has not been merged; see also
[issue #882](https://github.com/sfackler/rust-postgres/issues/882).

### What is changed

Every change in the source is marked with a `datarig:` comment. These groups:

**Result formats**:

- `src/transaction.rs`: `Transaction::bind_with_formats(statement, params, result_formats)`, a
  new public method: like `bind`, with the result format code of each column (`0` text, `1`
  binary; a single code applies to every column).
- `src/bind.rs`: `bind_with_formats`, the new function behind it (a copy of `bind` that calls
  `encode_bind_with_formats`).
- `src/query.rs`:
  - `encode_bind_with_formats`, a new function: `encode_bind` with `result_formats`;
  - `encode_bind_raw` takes `result_formats: &[i16]` and passes it to the Bind message instead
    of the hard-coded `Some(1)`;
  - its three existing callers (`query_typed`, `execute_typed`, `encode_bind`) pass `&[1]`,
    so every existing API still asks for binary exactly as upstream does.

**Cancel requests**:

- `src/cancel_query_raw.rs`: a cancel request counts as sent once it is written and flushed;
  the stream is then dropped instead of shut down, since a shutdown may fail or never end (an
  SSH channel the far end already closed, or whose end of file cannot be queued) and would
  otherwise fail or stall a cancel that was sent (the caller reports a cancel that was not
  sent).
- `src/cancel_query_raw.rs`, `src/cancel_query.rs`, `src/cancel_token.rs`, `src/lib.rs`: the
  `Settle` struct and `CancelToken::cancel_query_settled` / `cancel_query_raw_settled`: once the
  request is written and flushed the caller is told (`Settle::sent`), then the server is given
  `Settle::within` to close the connection, which it does once it has passed the cancel on to
  the session; they answer whether it did (`Settled::Closed`) or whether that is not known (no end
  of file within the bound, or reading failed: `Settled::Unknown`). The driver holds a cancel as
  on its way until then, so it does not land on the session's next statement, and says so when
  it stays unknown. The upstream functions behave as before.

**Names with their schema**:

- `src/prepare.rs`: the type lookups name every operator and type with its schema
  (`OPERATOR(pg_catalog.=)`): they run on the user's session, whose `search_path` may list a
  schema of its own before `pg_catalog`.

**Pipelined requests**: upstream
sends each step of the extended protocol (Parse, Bind, Execute) as a request of its own, ended
by `Sync`, and waits for its answer before the next one, so a portal's first page costs a round
trip per step. These additions put the steps of one request into one write with one `Sync`:

- `src/pipeline.rs` (new, all of it datarig's):
  - `encode_first_page` / `read_first_page`: `[BEGIN] + Bind + Describe (portal) +
    Execute(max_rows) + Sync`, answered with the first rows, whether the portal ran to its end,
    and the portal's current description (`FirstPage`). The `BEGIN` is Parse/Bind/Execute of
    the unnamed statement (a simple `Query` would end with a `ReadyForQuery` of its own, and the
    connection maps one `ReadyForQuery` to one request); run after the extended protocol's
    implicit transaction started, it turns that transaction into a block, so the portal bound
    after it outlives the `Sync`.
  - `execute_pipelined`: `[before] + Parse + Describe + Bind + Execute(max_rows) + [after] +
    Sync` of the unnamed statement (every column in text), for a statement expected to return
    no rows (`Executed`: rows affected, and the rows and description if it returned some after
    all). `before` and `after` are statements without rows sent as Parse/Bind/Execute in the
    same write (a read-only session's `BEGIN READ ONLY` and `COMMIT`). It takes the result
    columns' formats too (`Client::execute_pipelined_in`), for rows that are wanted.
  - The pipelined `BEGIN` of `encode_first_page` may be any statements without rows, sent in
    order (`BEGIN READ ONLY`, then `SET LOCAL search_path …`; or `SET TRANSACTION READ ONLY`
    first in the caller's block), and `FirstPage` carries the rows affected from the command
    tag. `execute_pipelined`'s `before` is likewise a list.
  - `prepare_wrapped`: `[before] + Parse + Describe (statement) + [after] +
    Sync` of a named statement, for a statement prepared in a transaction of the caller's
    (`BEGIN`, `SET LOCAL search_path …`, then `COMMIT`: the server resolves names when it
    parses, so a session whose search path is set per transaction behind a pooler parses with
    it). It answers a `Statement` like `Client::prepare`.
  - `encode_first_page_then`: `encode_first_page` with a statement sent after the Execute
    (`COMMIT` or `ROLLBACK`, as Parse/Bind/Execute of the unnamed statement), so the
    transaction, and the portal with it, ends in the round trip that read the first rows;
    `read_first_page` skips its three answers. `send_first_page` and `first_page_of` are its two
    halves (the response, then the page with its types looked up), so `bind_first_page_then`
    marks the transaction done as soon as the response says `COMMIT` succeeded. The portal of
    such a page is made with `Portal::ended` (`src/portal.rs`): it ended with its transaction,
    so dropping it sends no `Close` (which would be a request, and a round trip, of its own).
  - Both read the whole response up to its `ReadyForQuery` before looking up any type: a
    lookup is a request of its own, answered after this one.
- `src/transaction.rs`: a `begin` flag (`BEGIN` not sent yet) and the statements sent as that
  `BEGIN` (`begin_sql`, a list); `new_datarig`;
  `Transaction::bind_first_page` (sends the pending `BEGIN` with the first page) and
  `bind_first_page_then` (also ends the transaction in the same write; marks it done when that
  succeeded); `commit`,
  `rollback` and `Drop` send nothing while `BEGIN` has not been sent or for a handle on the
  caller's own block (`done`); `_savepoint` sets the new field.
- `src/client.rs`: `Client::transaction_pipelined` (a transaction whose `BEGIN` goes out with
  its first page) and `transaction_pipelined_with` (other statements as its `BEGIN`, e.g.
  `BEGIN READ ONLY` and `SET LOCAL …`), `Client::transaction_in_block` (a handle on the
  caller's open block that never commits or rolls it back) and `transaction_in_block_with`
  (with statements to send first in the block), `Client::execute_pipelined`,
  `execute_pipelined_in` (with the formats of the result columns) and
  `execute_pipelined_wrapped` (with statements before and after it), `Client::prepare_wrapped`.
- `src/prepare.rs`: `next_name`, the next statement name, shared with
  `pipeline::prepare_wrapped` (`s<prefix>_<n>` with a random prefix per process,
  see below).

**Command tags**:

- `src/simple_query.rs`: `command_tag`, a copy of `batch_execute` that keeps the tag of the
  last `CommandComplete` (upstream's simple-query API answers only the rows affected).
- `src/client.rs`: `Client::command_tag`, the public method behind it. The query session ends
  a transaction with it, because PostgreSQL answers `COMMIT` of an aborted transaction with the
  tag `ROLLBACK` and no error.

**Statements that live in one transaction** (a pooler in transaction mode
without prepared statement support, where the next transaction may run on another server
connection):

- `src/pipeline.rs`: `prepare_wrapped` takes `named`; `false` prepares the unnamed statement
  (`Statement::unnamed`, no `Close`, nothing left on the server).
- `src/client.rs`: `Client::prepare_unnamed_wrapped` (the unnamed statement after `before`,
  e.g. `BEGIN`), `Client::transaction_opened` (a transaction whose `BEGIN` the caller already
  sent: `new_datarig` with no `BEGIN` statements, ended as usual), and
  `Client::forget_typeinfo_statements` / `InnerClient::forget_typeinfo_statements` (drop the
  cached statements of type lookups so none outlives the caller's transaction; the looked-up
  types stay cached).
- `src/prepare.rs`: statement names are `s<prefix>_<n>`, the prefix drawn once per process
  (upstream: `s<n>`), so statements other clients left on a pooled server connection do not
  collide with this process's (`42P05`, prepared statement already exists).
- `src/lib.rs`: `mod pipeline` and `pub use pipeline::{Executed, FirstPage}`.

**A COPY no request reads**: upstream hands a CopyInResponse, CopyOutResponse or
CopyBothResponse that answers an ordinary request (`COPY … TO STDOUT` or `FROM STDIN` sent as a
query) to that request, which fails with "unexpected message from server" and drops its stream.
The connection then keeps reading the COPY's data in the background while the server keeps
sending it, or, for `FROM STDIN`, waits with the server for data neither side sends.

- `src/connection.rs`: each response knows whether its request expects the COPY sub-protocol
  (`copy`); a COPY that starts in the response to any other request ends the connection (the
  request fails as closed), so the socket closes and the server stops the COPY.
- `src/error/mod.rs`: the connection ends with a kind of its own, `UnexpectedCopy` ("the server
  started a COPY that no request asked for"), told by the new `Error::is_unexpected_copy`, so a
  caller can say why the connection ended. `RequestMessages::CopyOut`, a new variant written as `Single` is,
  marks the request of `copy_out` (`src/copy_out.rs`); that of `copy_in` is `CopyIn` already.
- `src/codec.rs`: `BackendMessages::starts_copy`, read from the message headers only, and
  `COPY_BOTH_RESPONSE_TAG` (postgres-protocol names no tag for CopyBothResponse).

**Runtime parameters shared with the caller**: upstream keeps the parameters the server
reports (`ParameterStatus`) in the `Connection`, which the caller polls in a task of its own,
so they cannot be read while it runs. The query session needs the current `DateStyle`,
`IntervalStyle` and `TimeZone` (all reported at startup and whenever they change), because the
values it reads in text are written in them.

- `src/parameters.rs` (new, all of it datarig's): `SharedParameters`, a cloneable handle on the
  parameters as last reported, with the number of reports of each after startup (`get`).
- `src/connection.rs`: `Connection::shared_parameters`, a new public method that hands out the
  handle; the connection updates it as each `ParameterStatus` arrives, before any message the
  server sent after it reaches its request.
- `src/lib.rs`: `mod parameters` and `pub use parameters::SharedParameters`.

**Whether the password was asked for**:

- `src/connect_raw.rs`, `src/client.rs`: `Client::password_asked`: whether the server asked for the
  password at the login. One that let the user in without it (`trust`) has not said that it is right.

**Warnings on Windows**: `src/client.rs` imports `PathBuf` only on Unix, where
`Addr::Unix` uses it (upstream imports it on every platform, an unused import on Windows).

Every upstream API behaves as before (but for a COPY no request reads, above); only callers of
the new functions pipeline.

**Upstream shape.** The additions are shaped so they could be offered upstream as they are:
`bind_first_page` is `bind` + `query_portal` in one round trip on an existing `Transaction`,
and a deferred `BEGIN` is a property of the transaction (`transaction_pipelined`), not of the
call. A fuller upstream design would let every `Transaction` method send the pending `BEGIN`
with its first request (here only `bind_first_page` does, and the others must not be used
first), and would expose a general pipeline builder rather than these two fixed shapes.

Packaging:

- `Cargo.toml`: cargo's generated header comment is replaced by a note about this copy; the
  `[[test]]` and `[[bench]]` targets and the `[dev-dependencies]` are removed (not built here).
  `Cargo.toml.orig` is upstream's, unchanged.
- `tests/`, `benches/` and `Cargo.lock` of the published package are left out.
- `rustfmt.toml` (empty) is added, so the workspace's formatting settings do not rewrite
  upstream's code.
- `CHANGELOG.md`, `README.md`, the licenses and `.cargo_vcs_info.json` are as published.

### Re-syncing with upstream

1. Fetch the new release: `cargo fetch` after bumping the version, or download
   `https://static.crates.io/crates/tokio-postgres/tokio-postgres-<version>.crate`, and check
   its sha256 against the `cksum` in the crates.io index.
2. Unpack it over `tokio-postgres/`, keeping `rustfmt.toml`.
3. Remove `tests/`, `benches/` and `Cargo.lock`; in `Cargo.toml` remove the `[[test]]` and
   `[[bench]]` targets and the `[dev-dependencies]`, and put the note back in place of the
   generated header.
4. Reapply the `datarig:` changes listed above (`git diff` of this directory against the
   previous release shows them; `src/pipeline.rs` is ours and carries over as it is, unless the
   `Row::new`, `Portal::new`, `Column` or `Statement::unnamed` internals it uses changed).
5. Update the version, checksum and commit in the table above, then run the workspace checks:
   `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and
   `cargo test --workspace` with `DATARIG_TEST_PG_URL` set (the driver's PG tests compare
   every type with `format('%s', …)` and round-trip it through SQL INSERT, and count the round
   trips of each kind of statement behind a latency proxy).

### When to drop it

Drop this copy and the `[patch.crates-io]` entry as soon as a tokio-postgres release lets a
caller choose the result format of each column when binding a portal (for example once #961 or
an equivalent API is released) **and** bind a portal and fetch its first rows in one round trip
after a pipelined `BEGIN` (or an equivalent pipeline API), and switch
`datarig-driver-postgres` to those APIs. Without the second, the first page of a result costs
three more round trips again. Until then,
follow each upstream release that fixes a bug or a security issue by re-syncing as above.

## mysql_async 0.37.1

| | |
|---|---|
| Upstream | [`mysql_async`](https://crates.io/crates/mysql_async) 0.37.1 from crates.io ([blackbeam/mysql_async](https://github.com/blackbeam/mysql_async)) |
| License | MIT OR Apache-2.0 (`mysql_async/LICENSE-MIT`, `mysql_async/LICENSE-APACHE`) |
| Package checksum | sha256 `40d11da0e2d9fad4640c9f9198ee431c6d68444568f83ef1f10f3367270071e4` (the crates.io index `cksum` of the `.crate` file) |
| Upstream commit | `ce4b27698c50fb945d8c9ff8c40a2a646be50b12` (`mysql_async/.cargo_vcs_info.json`, as published) |
| Used through | `[patch.crates-io]` in `Cargo.toml`, with `default-features = false` and `minimal-rust` (no TLS, no C compression library, no value conversion features); the workspace `exclude`s `vendor` |

### Why it is vendored

mysql_async connects only over a socket of its own: a TCP connection it opens, or a Unix
socket. Its `Endpoint` is crate-private, so a caller cannot hand it a stream it opened itself.
datarig's MySQL driver reaches a server through an SSH tunnel as the PostgreSQL driver does:
over a channel of the tunnel (`transport::Dialer`), never through a listener on a local port
(another local user could connect to that port first, and mysql_async takes a Unix socket for
a secure line and would send a `caching_sha2_password` password over it in clear).

It also always asks the server for multi-statements and `LOAD DATA LOCAL`, which datarig must
not have: with multi-statements one request could run a text the server reads as several
statements, and with `LOAD DATA LOCAL` a server could ask for any file of the client.

### What is changed

Every change in the source is marked with a `datarig:` comment.

- `src/io/mod.rs`: the trait `CustomStream` (any `AsyncRead + AsyncWrite + Send + Unpin`), the
  endpoint `Endpoint::Custom` over one (neither a socket nor secure unless the caller encrypted
  it, `StreamTls` and `Stream::upgrade_custom`; unencrypted, a full
  `caching_sha2_password` login sends the password encrypted with the server's public key;
  its liveness check is left to the stream's owner), and `Stream::custom`. `src/io/tls/rustls_io.rs` and `native_tls_io.rs` refuse TLS over such a
  stream (not built here: no TLS feature is on).
- `src/conn/mod.rs`: `Conn::connect_with_stream(opts, stream)`, a connection over the
  caller's stream (handshake, authentication, settings, init and setup commands as `Conn::new`
  does them, which now share them in `Conn::open`; it never moves to the server's socket file),
  and `Conn::is_mariadb`. `Conn::connect_with_stream_tls(opts, stream, tls)` (`connect_with_stream`
  is it without TLS): with a `StreamTls` (`src/io/mod.rs`), once the server's handshake offers
  `CLIENT_SSL` the connection sends its SSLRequest and hands the stream to the caller's
  `upgrade` (datarig's own TLS handshake), then goes on over the stream it gives back; a server
  without `CLIENT_SSL` gets the connection unencrypted, or `DriverError::NoClientSslFlagFromServer`
  when `required`. Such a stream counts as secure (a full `caching_sha2_password` login sends the
  password inside TLS) only when the caller says the password may go over it
  (`StreamTls::password_ok`); otherwise that login fails with
  `DriverError::PasswordOverUnverifiedTls` before it sends anything.
  `continue_caching_sha2_password_auth`: a full login over a
  connection that is neither secure nor a socket encrypts the password with the key of the
  options (`server_public_key`) when there is one and then never asks the server for its key;
  without one it asks (`0x02`) only when `public_key_retrieval` is on, and otherwise fails
  with `DriverError::PublicKeyRetrievalDisabled` before it sends anything (the key the server
  sends comes over the same unencrypted connection, so anyone in between could send theirs).
  A key packet without a key is `DriverError::UnexpectedPacket`; the key (the options' or the
  server's) must pass `server_public_key_ok` before it is used, else the login fails with
  `DriverError::InvalidServerPublicKey`; and a password too long for
  the key's RSA-OAEP (more than `k - 2 * 20 - 2` bytes with its terminating zero, `k` the key's
  size in bytes: 213 bytes of password with a 2048-bit key) fails with
  `DriverError::PasswordTooLongForKey` before it sends anything (upstream panics on all
  three: `packet[1..]`, and mysql_common's PEM parser and `encrypt`).
- `src/server_key.rs` (new, all of it datarig's): `server_public_key_ok`, whether a key is
  an RSA public key in PEM (PKCS#1 or SubjectPublicKeyInfo) of 2048 bits or more, checked the
  way mysql_common's parser reads it (the first block, its base64, the DER lengths, a modulus
  that is not zero), so a key that passes is one it reads without panicking. datarig's driver
  checks the profile's key file with it too. `Cargo.toml` depends on `data-encoding` for it.
- `src/opts/mod.rs`: the client capabilities never include `CLIENT_MULTI_STATEMENTS` nor
  `CLIENT_LOCAL_FILES`, and include `CLIENT_SESSION_TRACK`, so the server reports changes of the
  session (the variables it tracks, the current database) in its OK packets. `MysqlOpts`'s
  `Debug` is written out instead of derived, so it never prints the password. Two options:
  `server_public_key` (the server's RSA public key in PEM, `None` by default) and
  `public_key_retrieval` (whether the server may be asked for its key, `true` by default as
  upstream does), with their `OptsBuilder` setters and `Opts` getters.
- `src/queryable/query_result/mod.rs`: `QueryResult::next_in_set` and
  `QueryResult::to_next_set`, the two halves of `next`: the first says the end of a result set as
  soon as the server does, the second goes to the next one. `next` does both and so waits for the
  start of the next result set, which a procedure may take long to reach, before it says that
  one ended.
- `src/error/mod.rs`: `DriverError::PublicKeyRetrievalDisabled`,
  `DriverError::PasswordTooLongForKey` and `DriverError::InvalidServerPublicKey`.
- `src/lib.rs`: `pub use self::io::CustomStream`, `mod server_key` and
  `pub use self::server_key::server_public_key_ok`.

Packaging: `Cargo.toml`'s generated header comment is replaced by a note about this copy; its
`[[test]]` targets, `[dev-dependencies]` and `[profile.bench]` are removed (not built here).
`Cargo.toml.orig` is upstream's, unchanged. `tests/` and the `Cargo.lock` of the published
package are left out; `rustfmt.toml` (empty) is added, so the workspace's formatting settings do
not rewrite upstream's code. Everything else is as published.

### Re-syncing with upstream

1. Fetch the new release (`cargo fetch` after bumping the version, or
   `https://static.crates.io/crates/mysql_async/mysql_async-<version>.crate`) and check its
   sha256 against the `cksum` in the crates.io index.
2. Unpack it over `mysql_async/`, keeping `rustfmt.toml`; remove `tests/` and `Cargo.lock`;
   in `Cargo.toml` remove the `[[test]]` targets, the `[dev-dependencies]` and
   `[profile.bench]`, and put the note back in place of the generated header.
3. Reapply the `datarig:` changes listed above (`git diff` of this directory against the
   previous release shows them).
4. Update the version, checksum and commit in the table above, then run the workspace checks
   with `DATARIG_TEST_MYSQL_URL` set (and once more with `DATARIG_TEST_DIAL=tcp`).

### When to drop it

Drop this copy and its `[patch.crates-io]` entry once a mysql_async release can connect over a
stream the caller opened **and** lets the caller leave multi-statements and `LOAD DATA LOCAL`
off, and switch `datarig-driver-mysql` to those APIs. Until then, follow each upstream release
that fixes a bug or a security issue by re-syncing as above.

## ssh-key 0.7.0-rc.12

| | |
|---|---|
| Upstream | [`ssh-key`](https://crates.io/crates/ssh-key) 0.7.0-rc.12 from crates.io, part of [RustCrypto/SSH](https://github.com/RustCrypto/SSH) |
| License | Apache-2.0 OR MIT (`ssh-key/LICENSE-APACHE`, `ssh-key/LICENSE-MIT`) |
| Package checksum | sha256 `0701b552e6bd8f13a6e07bde25307c32d7daad80a79b65832d110c0416e7b638` (the crates.io index `cksum` of the `.crate` file) |
| Upstream commit | `9a7a73baf33d83dd3d8b8b862c417a04c1e613eb`, path `ssh-key` (`ssh-key/.cargo_vcs_info.json`, as published) |
| Used through | `[patch.crates-io]` in `Cargo.toml`: russh (`datarig-ssh`) reads key files with it and pins this exact version; the workspace `exclude`s `vendor` |

### Why it is vendored

OpenSSH writes the private scalar of an ECDSA key (`BEGIN OPENSSH PRIVATE KEY`) as an `mpint`,
which drops leading zero bytes: the scalar of about one P-256 key in 512 that `ssh-keygen -t
ecdsa` makes is 31 bytes or shorter. ssh-key refused every scalar shorter than 32 bytes, so such
a key failed to load ("length invalid"), or, with a passphrase, looked like a wrong passphrase.
P-384 and P-521 keys were not affected (their scalars are longer than 32 bytes even so), nor
were PEM and PKCS#8 keys (fixed-length scalars). Upstream fixed it in 0.7.0
([RustCrypto/SSH#620](https://github.com/RustCrypto/SSH/issues/620)); russh 0.65.4 still pins this
release candidate.

### What is changed

The change in the source is marked with a `datarig:` comment:

- `src/private/ecdsa.rs`: `EcdsaPrivateKey::decode` reads a scalar of half the curve's size or
  longer (zero-padded on the left, as before), instead of 32 bytes or longer for every curve.
  That is never stricter than OpenSSH, which refuses a scalar of half the order's bits or fewer.

`crates/ssh/src/keys/tests.rs` makes such keys from fixed scalars in every format (OpenSSH
plain and encrypted, SEC1, PKCS#8 plain and encrypted, for P-256, P-384 and P-521) and checks
that each loads, is the key `ssh-keygen -y` names and signs.

### Re-syncing with upstream

1. Fetch the new release (`cargo fetch` after russh moves to it, or
   `https://static.crates.io/crates/ssh-key/ssh-key-<version>.crate`) and check its sha256
   against the `cksum` in the crates.io index.
2. Unpack it over `ssh-key/`, keeping `rustfmt.toml`; remove `tests/` and `Cargo.lock`; in
   `Cargo.toml` remove the `[[test]]` targets and the `[dev-dependencies]`, and put the note
   back in place of the generated header.
3. Reapply the `datarig:` change above, unless upstream fixed the check.
4. Update the version, checksum and commit in the table above, then run the workspace checks
   (`cargo test -p datarig-ssh` makes the keys with `ssh-keygen` and `openssl`).

### When to drop it

Drop this copy and its `[patch.crates-io]` entry once the ssh-key release russh depends on reads
an OpenSSH P-256 key with a scalar shorter than 32 bytes (the test above passes without the
copy).

## tiberius 0.13.0

| | |
|---|---|
| Upstream | [`tiberius`](https://crates.io/crates/tiberius) 0.13.0 from crates.io ([prisma/tiberius](https://github.com/prisma/tiberius)) |
| License | MIT OR Apache-2.0 (`tiberius/LICENSE-MIT.txt`, `tiberius/LICENSE-APACHE.txt`) |
| Package checksum | sha256 `e07324791de2bdaed058af4aa433a0b5ec5c0beac407a9797419c19805df2415` (the crates.io index `cksum` of the `.crate` file) |
| Upstream commit | `7fd75bb7070fe6ea41374698abf78928bb983bda` (`tiberius/.cargo_vcs_info.json`, as published; it says the tree was `dirty` when packaged) |
| Used through | `[patch.crates-io]` in `Cargo.toml`, with `default-features = false` and `tds80` and `rustls` (no `native-tls`, `vendored-openssl`, `winauth`, GSSAPI, `sspi-rs` nor value conversion features); the workspace `exclude`s `vendor` |

### Why it is vendored

SQL Server's TDS 7.x carries the TLS handshake inside its PRELOGIN packets, so the client must
run the handshake itself: datarig-tls cannot do it over the raw stream as it does for the other
engines. tiberius's `rustls` feature then brings its own TLS policy: tokio-rustls with its
default features (the `aws-lc-rs` provider, C and assembly built with every build), the
system's roots through `rustls-native-certs`, and its own trust switches (`trust_cert`, CA
files), not the profile's TLS mode with datarig-tls's verifiers. It also gives the caller no
way to see the transaction changes the server reports, nor what the server answered to the
PRELOGIN's encryption option, and it sends the machine's host name, read with two `unsafe`
calls, in every login.

### What is changed

Every change in the source is marked with a `datarig:` comment.

**TLS from the caller**:

- `src/client/config.rs`: `Config::tls_client_config(config, name)`, the rustls
  `ClientConfig` and server name the handshake uses as they are (datarig-tls's
  `Connector::client_config`); the struct `CallerTls` that keeps them. Without them a connection
  that needs TLS fails (`Error::Tls`). The upstream trust and client certificate settings stay
  and are not read by this backend (their dead-code warnings allowed under `rustls`).
- `src/client/tls_stream/rustls_tls_stream.rs`: `TlsStream::new` runs the handshake with the
  caller's configuration (with the `tds/8.0` ALPN protocol added for TDS 8.0 strict mode, as
  upstream); upstream's crypto provider choice (aws-lc-rs), root store, trust bypass and client
  certificate loading, and their tests, are removed. A rustls error that fails the handshake is
  `Error::TlsHandshake` (the rustls error whole, for the caller to word); any other io error is
  `Error::Io` as upstream.
- `src/client/tls_stream.rs`: the shared CA loader (`certs`) is built for the other backends
  only.
- `src/error.rs`: `Error::TlsHandshake(TlsError)` and `TlsError`, a rustls error with `Eq`
  (`Error` is `Eq`).
- `src/tds/codec/pre_login.rs`: the encryption the connection takes from the PRELOGIN's answer
  follows MS-TDS 2.2.6.5 where upstream did not: a client without encryption (`NOT_SUP`) and a
  server answering `OFF`, and a client asking `OFF` of a server answering `NOT_SUP`, get no
  encryption at all (upstream took `ON` and so needed a TLS handshake neither asked for); a
  client without encryption and a server that requires it fail (`Error::Protocol`).
- `Cargo.toml`: the `rustls` feature takes `tokio-rustls` (default features off, `tls12`) and
  `tokio-util` only; `rustls-native-certs`, `rustls-webpki`, `webpki-roots` and the
  `rustls-webpki-roots` feature are removed.

**What the server reports**:

- `src/tds/context.rs`, `src/tds/stream/token.rs`, `src/tds.rs`, `src/lib.rs`: the public enum
  `TransactionEvent` (`Begin`, `Commit`, `Rollback`, `Defect`), one kept for each transaction
  ENVCHANGE token the token stream reads, in order; the PRELOGIN's encryption answer and the
  level taken (`src/client/connection.rs` records them).
- `src/client.rs`: `Client::take_transaction_events`, `Client::in_transaction`,
  `Client::server_encryption` and `Client::negotiated_encryption`; `Client::transaction_over`, for a
  transaction that the server says is gone.

**Cancel**:

- `src/client/connection.rs`: `cancel_request` (behind `Client::cancel_query`) reads the
  server's answer to the Attention signal packet by packet, until a message ends with the
  acknowledging DONE (`DONE_ATTN`, always a message's last token): what was read of the
  cancelled response is dropped. Upstream read tokens from where the last reader stopped and
  stopped at the first end of a message, so against SQL Server 2022 and 2025 a cancel after the
  request's future was dropped failed ("Never got a DONE token acknowledging the Attention
  signal."), and a result stream dropped in the middle of a token would have left that read out
  of step. The transaction changes in there are still found (`TransactionWatch`): an ENVCHANGE token
  that ends a transaction holds its descriptor, so its bytes are told from any others. A cancel whose
  future is dropped while it reads leaves the connection unusable. It
  returns `()`; `TokenStream::flush_done_attention` is removed and `TokenDone::is_attention`
  is unused.

**The limit on an answer**:

- `src/client.rs`, `src/tds/stream/token.rs`: `Client::simple_query_unlimited` and
  `Client::query_unlimited`, whose answer is waited for as long as it takes. Upstream has one limit
  for every answer of a connection (`Config::command_timeout`, 30 seconds unless set): a statement for
  which the server sends nothing that long, as it waits for a lock or works, loses the connection.

**Results**:

- `src/tds/stream/query.rs`: `QueryStream::take_counts` and `QueryStream::take_messages`, the
  row counts of the DONE tokens that carry one and the INFO tokens' messages (`PRINT`) the stream
  passed over, in order; upstream dropped both, so a batch's rows changed and the server's words
  could not be read. `src/tds/codec/token/token_done.rs`: `TokenDone::count`.
- `src/row.rs`, `src/tds/codec/token/token_col_metadata.rs`, `src/tds/stream/query.rs`,
  `src/tds/stream/command.rs`: `Column::collation`, the collation a result column's metadata
  gives (a character column's; `None` for others and for a `Column::new`), which says the code
  page its `char`, `varchar` and `text` values are decoded with. Upstream dropped it with the
  metadata, so a caller could not tell which table decoded a value. Both result streams build
  their columns with `TokenColMetaData::columns`, which keeps it.
- `src/row.rs`, `src/tds/codec/token/token_col_metadata.rs`: `Column::max` (and
  `Column::with_max`), whether a result column is `varchar(max)`, `nvarchar(max)` or
  `varbinary(max)` (its metadata gives the length `0xFFFF`). Upstream dropped the length with the
  metadata, so a caller could not tell such a column, whose values the session's `TEXTSIZE` cuts,
  from a sized one, whose values it never does.
- `src/row.rs`, `src/tds/codec/token/token_col_metadata.rs`: `Column::time_scale` (and
  `Column::with_time_scale`), the digits of a second a `time`, `datetime2` or `datetimeoffset`
  column declares, as its metadata gives them. Upstream dropped them with the metadata, so a
  caller knew the precision of such a column only from a value of it.
- `src/tds/codec/column_data/string.rs`, `src/tds/codec/column_data/var_len.rs`,
  `src/tds/codec/column_data/text.rs`: a `char`, `varchar` or `text` value its collation's code
  page does not decode (the code page has no table here, as 437 and 850, or the table does not
  define the bytes, as 949's user-defined area) is `ColumnData::Binary` of its bytes
  (`string::code_page_value`), which its column's character type tells from a binary value;
  upstream failed the whole result with `Error::Encoding`, so no row of it could be read. A
  `sql_variant` holding such text is handed over likewise (below).
- `src/tds/codec/column_data/string.rs`: a `char`, `varchar` or `text` value of code page 936
  or 950 (the collations upstream decodes with `GB18030` and `BIG5`) is always
  `ColumnData::Binary` of its bytes (`string::code_page_value`), whatever they hold: those
  tables give other characters than the server's for some bytes (936's 0xA2E3 is the server's
  private-use U+E76C and `€` there), so the caller decodes them with the server's own tables.
  Upstream decoded them with those tables.
- `src/tds/codec/column_data.rs`, `src/tds/codec/column_data/sql_variant.rs`: a `char` or
  `varchar` value held in a `sql_variant` that is not all ASCII is `ColumnData::VariantText`, a
  new value form: its bytes and the value's own collation (a value inside a `sql_variant` has
  no column collation to say it), for the caller to decode with its code page and to mark one
  it does not decode. Upstream decoded it here, with tables that give other characters than the
  server's for some bytes (936 and 950, GB18030 and Big5 here), and failed the whole result with
  `Error::Encoding` for a code page without a table (437, 850) or bytes a table does not define.
  ASCII bytes are text as before. Written back into a `sql_variant` (`sql_variant::encode`) it
  is the `varchar` it came as; it is never sent without that type.
- `src/tds/codec/column_data.rs`, `src/tds/codec/column_data/string.rs`,
  `src/tds/codec/column_data/var_len.rs`, `src/tds/codec/column_data/text.rs`,
  `src/tds/codec/column_data/xml.rs`, `src/tds/codec/column_data/sql_variant.rs`: an `nchar`,
  `nvarchar`, `ntext` or `xml` value that is not valid UTF-16, also one held in a `sql_variant`,
  is `ColumnData::InvalidUtf16`, a new value form: its bytes, for the caller to mark. The server
  stores any 16-bit units (half of a surrogate pair among them), and sends such a half of valid
  text where it cuts a long `FOR JSON` or `FOR XML` result into rows. Upstream failed the whole
  result with `Error::Protocol`, which a caller cannot tell from a stream out of step, so the
  driver gave the connection up, though it still worked; with `Config::lossy_utf16_decoding` it put U+FFFD in place of the
  unit without a word, so the caller took another text for the value. That setting does nothing
  here. A value of an odd number of bytes stays an error. It is never sent.
- `src/sql_read_bytes.rs`, `src/tds/codec/token/token_error.rs`,
  `src/tds/codec/token/token_env_change.rs`, `src/tds/codec/token/token_col_info.rs`,
  `src/tds/codec/token/token_tab_name.rs`, `src/tds/codec/token/token_login_ack.rs`: a name (a result column's, a database's) or the text
  of an error or a `PRINT` that is not valid UTF-16 is read with U+FFFD in place of each invalid
  unit. Upstream gave `Error::Protocol` there too. Its connection still works after that error, but
  the driver gives it up, as it cannot tell the error from a stream out of step.
- `src/tds/collation.rs`: `Collation::code_page`, the number of the collation's code page
  (65001 for UTF-8, 437 and 850 by the sort order, else of the table it decodes with; `None`
  when not known). A collation with the UTF-8 flag (`fUTF8`) is UTF-8 (`Collation::encoding`);
  upstream took its locale's code page, so UTF-8 text held in a `sql_variant` (the only place
  the server sends that flag to this client) read as other characters (Hangul as `í•œ`).
- `src/tds/codec/column_data/money.rs`: `money` and `smallmoney` are decoded as a `Numeric` of
  scale 4, the value exactly; upstream made them an `f64`, which loses digits past 2^53
  ten-thousandths (about 900 billion). Its two decode tests follow.

**No host name**:

- `src/tds/codec/login.rs`: the login's client host name is empty unless the caller sets it
  (`Config::client_name`); upstream read the machine's name with `gethostname` (Unix) or
  `GetComputerNameW` (Windows), both `unsafe`. `Cargo.toml` drops `libc`.

Two `unsafe` blocks stay: the `BufMut` implementations of `BytesMutWithDataColumns` and
`BytesMutWithTypeInfo` (`src/tds/codec/token/token_row/bytes_mut_with_data_columns.rs`,
`src/tds/codec/column_data/bytes_mut_with_type_info.rs`), which forward each call to the
wrapped `BytesMut` and add nothing of their own.

Packaging: `Cargo.toml`'s generated header comment is replaced by a note about this copy; its
`[[example]]` and `[[test]]` targets and `[dev-dependencies]` are removed. `Cargo.toml.orig` is
upstream's, unchanged. `tests/`, `examples/`, `docker/` (test server images and certificates),
`docker-compose.yml`, `flake.nix`, `flake.lock`, `rust-toolchain`, `deny.toml`, `.github/`,
`.envrc`, `.editorconfig`, `.gitleaks.toml` and the `Cargo.lock` of the published package are
left out. `.rustfmt.toml` (upstream's) is kept, so the workspace's formatting settings do not
rewrite upstream's code. Everything else is as published.

`crates/drivers/mssql/tests/probe_mssql.rs` checks the changes against SQL Server 2022 and 2025
(CI's `integration (SQL Server)` jobs): a login over each TLS mode and what the server says it
got, a certificate refused by datarig-tls's verifier, the transaction changes, and a cancel
after a dropped request or result stream.

### Re-syncing with upstream

1. Fetch the new release (`cargo fetch` after bumping the version, or
   `https://static.crates.io/crates/tiberius/tiberius-<version>.crate`) and check its sha256
   against the `cksum` in the crates.io index.
2. Unpack it over `tiberius/`; remove what Packaging above leaves out; in `Cargo.toml` remove
   the `[[example]]` and `[[test]]` targets and the `[dev-dependencies]`, and put the note back
   in place of the generated header.
3. Reapply the `datarig:` changes listed above (`git diff` of this directory against the
   previous release shows them).
4. Update the version, checksum and commit in the table above, then run the workspace checks
   with `DATARIG_TEST_MSSQL_URL` and `DATARIG_TEST_MSSQL_ADMIN_URL` set (dev/README.md).

### When to drop it

Drop this copy and its `[patch.crates-io]` entry once a tiberius release takes the caller's
rustls configuration without a crypto provider of its own **and** reports the transaction
changes and the PRELOGIN answer, and switch `datarig-driver-mssql` to those APIs. Until then,
follow each upstream release that fixes a bug or a security issue by re-syncing as above.

## Third-party code built into the binary: pg_query 6.2.0

Not vendored (a normal crates.io dependency of `datarig-core`), but it compiles C code into
the binary, so its licenses are kept here, in `licenses/pg_query/`. The published crate does
not include them.

| | |
|---|---|
| Crate | [`pg_query`](https://crates.io/crates/pg_query) 6.2.0 ([pganalyze/pg_query.rs](https://github.com/pganalyze/pg_query.rs)), MIT (`LICENSE-pg_query.rs`) |
| C library | libpg_query 17-6.2 ([pganalyze/libpg_query](https://github.com/pganalyze/libpg_query)), BSD-3-Clause (`LICENSE-libpg_query`): PostgreSQL 17.7's parser and scanner extracted as a library |
| PostgreSQL source in it | PostgreSQL License (`COPYRIGHT-PostgreSQL`, from `REL_17_STABLE`) |
| Also compiled in | protobuf-c (BSD-2-Clause, `LICENSE-protobuf-c`) and xxHash (BSD-2-Clause, `LICENSE-xxhash`), from `libpg_query/vendor` |
| Used for | the safety classifier (`crates/core/src/sql/risk.rs`) and the splitter's differential tests (`sql/split/tests.rs`) |
| Build needs | a C compiler (`cc`) and libclang (`bindgen`); both are on GitHub's hosted runners (Linux, macOS, Windows) and come with Xcode or LLVM. `protoc` is not needed (the crate ships its generated protobuf code and regenerates it only when `protoc` is found) |
| Binary size | about +3.6 MB in the release build |

All five licenses are permissive and ask only that the copyright notices and license texts go
with the source and binary distributions: ship `licenses/pg_query/` with a release.

## Third-party code built in by the SQLite driver: SQLite 3.54.1

Not vendored (rusqlite 0.43 with its `bundled` feature, a crates.io dependency of
`datarig-driver-sqlite`), but libsqlite3-sys compiles the SQLite amalgamation into the crate,
so SQLite's notice is kept here, in `licenses/sqlite/`: the notices script appends it, and a
release ships `licenses/sqlite/` next to `licenses/pg_query/`.

| | |
|---|---|
| Crates | [`rusqlite`](https://crates.io/crates/rusqlite) 0.43.0 and [`libsqlite3-sys`](https://crates.io/crates/libsqlite3-sys) 0.40.0 ([rusqlite/rusqlite](https://github.com/rusqlite/rusqlite)), MIT (listed by cargo-about) |
| C library | SQLite 3.54.1 ([sqlite.org](https://sqlite.org/copyright.html)), public domain (`PUBLIC-DOMAIN-SQLite`) |
| Used for | opening a profile's SQLite file (`crates/drivers/sqlite`) |
| Build needs | a C compiler (`cc`), as pg_query; no libclang (the crate ships its bindings) |
| Build options | pinned by `crates/drivers/sqlite/tests/bundled_library.rs` |
