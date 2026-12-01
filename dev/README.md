# dev: test databases and services

Docker Compose services for developing and testing datarig: PostgreSQL 17 (with the test data
the integration tests expect), MySQL 8.4 and MariaDB 11.4 (with the data the MySQL driver's
tests expect), SQL Server 2022, PgBouncer and an OpenSSH bastion. Every credential here is a throwaway for local
testing.

## Start

```sh
cd dev
docker compose up -d        # the first start loads init/*.sql and init-mysql/*.sql (a minute or two)
docker compose ps           # wait until both databases are healthy
```

Optional services (compose profiles):

```sh
docker compose --profile pooler up -d pgbouncer
docker compose --profile mariadb up -d mariadb
docker compose --profile sqlserver up -d sqlserver

sh ssh/make-fixture.sh      # SSH keys for the bastion, written to ssh/.fixture (git-ignored)
docker compose --profile ssh up -d --build ssh-bastion
```

## Services

| Service | Host port | User / password | Database | Notes |
|---|---|---|---|---|
| PostgreSQL 17 (`datarig-pg`) | 55432 | `datarig` / `datarig` | `datarig` | scram-sha-256 authentication |
| MySQL 8.4 (`datarig-mysql`) | 53306 | `datarig` / `datarig` | `datarig` (tables in `shop`) | root password `datarig-root` |
| MariaDB 11.4 (`datarig-mariadb`, profile `mariadb`) | 53316 | `datarig` / `datarig` | `datarig` (tables in `shop`) | root password `datarig-root`; performance_schema on |
| SQL Server 2022 (`datarig-mssql`, profile `sqlserver`) | 51433 | `datarig` / `Datarig-pw-1` | `shop` (and `datarig`) | sa password `Datarig-sa-1`; Developer edition; see below |
| PgBouncer 1.25 (`datarig-pgbouncer`, profile `pooler`) | 56432 | `datarig` / `datarig` | `datarig` | transaction mode, no prepared statements, round robin over three server connections, `options` dropped |
| OpenSSH bastion (`datarig-ssh-bastion`, profile `ssh`) | 127.0.0.1:52222 | `tunnel` (key) / `pw` (password `datarig-pw`) | | forwards only to `postgres:5432`, `pgbouncer:5432` and `mysql:3306` |

- PostgreSQL: `postgres://datarig:datarig@127.0.0.1:55432/datarig`
- PgBouncer: `postgres://datarig:datarig@127.0.0.1:56432/datarig`
- MySQL: `mysql://datarig:datarig@127.0.0.1:53306/shop` (the user may use `shop` and its own
  `datarig`)
- MariaDB: `mysql://datarig:datarig@127.0.0.1:53316/shop` (likewise)

### SQL Server

The image is `linux/amd64` only: on Apple silicon Docker Desktop runs it under Rosetta. It has
no init directory, so the databases and the login are loaded once the server is healthy (from
the repository's root; loading again changes nothing):

```sh
docker compose -f dev/docker-compose.yml --profile sqlserver up -d sqlserver
docker compose -f dev/docker-compose.yml --profile sqlserver ps sqlserver   # wait for healthy
bash .github/scripts/load-mssql-test-db.sh datarig-mssql
```

`init-mssql/*.sql` makes the databases `shop` and `datarig` and the login `datarig`, a member of
`db_owner` in both and of nothing on the server. The Developer edition is licensed for
development and test only.

## Data

- PostgreSQL (`init/*.sql`): the `shop` schema (users, products, orders, order_items, reviews,
  audit_log without a primary key, the `order_summary` view), `analytics.daily_stats`, and
  `analytics.events` with 4,000,000 rows for paging, cancel and memory tests. The first eight
  users are hand-made edge cases: CJK text, emoji and ZWJ sequences, combining marks, full- and
  half-width characters, tabs and newlines in values, NULLs and very long text. The last rows of
  `02_seed.sql` add Korean users, products, reviews, an order and an audit entry: long Hangul
  text, Hangul mixed with Latin, other CJK and emoji, compatibility jamo, and a name in
  decomposed jamo (NFD) for width and normalization checks. Their text is written as `U&''`
  escapes the server decodes on load, with an English comment on each row.
- MySQL and MariaDB (`init-mysql/*.sql`, the same files on both): a comparable `shop` schema,
  the same Korean rows (as `_utf8mb4 X''` hex literals) and about 1,000,000 `events` rows.

The integration tests create and drop their own tables; they leave `public` empty. On MySQL they
make only `zz_`-named tables, databases and accounts, and drop them.

## Environment variables for the tests

| Variable | Value |
|---|---|
| `DATARIG_TEST_PG_URL` | `postgres://datarig:datarig@127.0.0.1:55432/datarig` |
| `DATARIG_TEST_POOLER_URL` | `postgres://datarig:datarig@127.0.0.1:56432/datarig` |
| `DATARIG_TEST_SSH_BASTION` | `127.0.0.1:52222` |
| `DATARIG_SSH_FIXTURE` | the directory `ssh/make-fixture.sh` printed |
| `DATARIG_TEST_MYSQL_URL` | `mysql://datarig:datarig@127.0.0.1:53306/shop` |
| `DATARIG_TEST_MYSQL_ADMIN_URL` | `mysql://root:datarig-root@127.0.0.1:53306/` (looks at the driver's sessions from the side, makes test accounts) |
| `DATARIG_TEST_MYSQL_CLIENT` | `docker exec -i datarig-mysql mysql -udatarig -pdatarig shop` (the MySQL client of the lexer and classifier tests) |
| `DATARIG_TEST_MSSQL_URL` | `mssql://datarig:Datarig-pw-1@127.0.0.1:51433/shop` |
| `DATARIG_TEST_MSSQL_ADMIN_URL` | `mssql://sa:Datarig-sa-1@127.0.0.1:51433/master` (looks at the test's sessions from the side) |
| `DATARIG_TEST_PG_TLS_URL` | `postgres://datarig:datarig@localhost:55433/datarig` (the TLS servers below) |
| `DATARIG_TEST_MYSQL_TLS_URL` | `mysql://datarig:datarig@localhost:53307/datarig` |
| `DATARIG_TEST_MYSQL_TLS_ADMIN_URL` | `mysql://root:datarig-root@localhost:53307/` |
| `DATARIG_TEST_TLS_CERTS` | the directory `tls/make-certs.sh` printed |
| `DATARIG_TEST_MYSQL_SSLMODE` | the TLS mode of the MySQL suite's profiles (default `DISABLED`; CI runs it again with `PREFERRED`) |
| `DATARIG_REQUIRE_PG`, `DATARIG_REQUIRE_POOLER`, `DATARIG_REQUIRE_SSH`, `DATARIG_REQUIRE_MYSQL`, `DATARIG_REQUIRE_MSSQL`, `DATARIG_REQUIRE_TLS` | `1` makes a missing service a failure instead of a skip |

The MySQL tests run against MariaDB too: point `DATARIG_TEST_MYSQL_URL` and
`DATARIG_TEST_MYSQL_ADMIN_URL` at port 53316 and set `DATARIG_TEST_MYSQL_CLIENT` to
`docker exec -i datarig-mariadb mariadb -udatarig -pdatarig shop`. Tests that need what MariaDB
does not offer check its refusal instead and say so with a `MARIADB` line.

The cancel tests of `crates/drivers/mysql/tests/cancel_nops_mariadb.rs` need a MariaDB with
performance_schema off, as MariaDB ships; the dev service above has it on, so they print
`SKIPPED` unless `DATARIG_TEST_MARIADB_NOPS_URL` is set (`DATARIG_REQUIRE_MARIADB_NOPS=1` makes
it a failure, as CI does). A scratch one from the same image, removed again afterwards:

```sh
bash .github/scripts/start-mariadb.sh "$(docker inspect -f '{{.Config.Image}}' datarig-mariadb)" 13309 zz-datarig-mariadb-nops ps=off
DATARIG_TEST_MARIADB_NOPS_URL=mysql://datarig:datarig@127.0.0.1:13309/shop \
  cargo test -p datarig-driver-mysql --test cancel_nops_mariadb --locked
docker rm -f zz-datarig-mariadb-nops
```

## TLS servers

Scratch servers for the TLS tests, never the services above or their volumes: PostgreSQL 17 on
55433 (every login over TLS; the user `zz_cert` logs in with its client certificate) and MySQL
8.4 on 53307 (`require_secure_transport=ON`), with throwaway certificates made by
`tls/make-certs.sh` (git-ignored, never committed), on the compose network so the SSH bastion
reaches them as `pg-tls.test` and `mysql-tls.test`.

```sh
sh tls/make-certs.sh          # prints the certificates' directory (default tls/.fixture)
sh tls/up.sh tls/.fixture     # starts zz_datarig_pg_tls and zz_datarig_mysql_tls
sh tls/down.sh                # removes them
```

## Stop and reset

```sh
docker compose --profile pooler --profile ssh --profile mariadb --profile sqlserver down      # stop; the data stays in named volumes
docker compose --profile pooler --profile ssh --profile mariadb --profile sqlserver down -v   # also delete the volumes: the next start loads the init scripts again
```

The data lives in the named volumes `datarig-pgdata`, `datarig-mysqldata`,
`datarig-mariadbdata` and `datarig-mssqldata`. CI does not use this file: `.github/workflows/ci.yml` starts the same
images as service containers.

## Vim test cases

The editor's vim tests compare each command with what Neovim does on the same text.
`vim-cases.py` runs a JSON list of cases in a headless Neovim (without your config) and prints
the rows for those tables; see the script for the format. It needs `nvim` on `PATH`.

```sh
python3 dev/vim-cases.py cases.json > rows.rs
```
