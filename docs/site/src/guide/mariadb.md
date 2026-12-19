# MariaDB

MariaDB 10.6 and newer is reached through the MySQL driver: a profile has `driver = "mariadb"`,
and a URL starts with `mariadb://` (or `mysql://`). CI runs the driver's tests against MariaDB
11.4 and 10.11. Which engine a session is on is decided by the server, not the profile; see
[MySQL and MariaDB](mysql.md) for how, and for everything the two engines share.

## What datarig does on MariaDB

| What | On MariaDB | Notes |
|------|------------|-------|
| Connect | Yes | TLS, SSH tunnels and session presets as for MySQL. |
| Read tables and run statements | Yes | MariaDB's own executable comments (`/*M! … */`) are judged as what they run. |
| Read-only profiles | Yes | As for MySQL; functions that are not built-ins run only where `read_only_functions` allows them ([Environments](environments.md#allowing-functions-on-read-only)). |
| Filter a table | Yes | As for MySQL ([Filtering](filtering.md)). |
| Export | Yes | CSV, JSON and SQL ([Export](export.md)). |
| Copy as SQL | Partly | A `TIMESTAMP` value is refused: MariaDB reads no offset in a timestamp. |
| Edit and apply | Yes | Text is compared under `utf8mb4_nopad_bin` ([Editing data](editing.md)). |
| Show and open DDL | Yes | As for MySQL. |
| Query plans | Yes | Asked as JSON (`EXPLAIN FORMAT=JSON`); with `ANALYZE` as `ANALYZE FORMAT=JSON`, its writes rolled back as on MySQL, a typed `ANALYZE <statement>` too ([Plans](plans.md)). |
| Row estimates | Partly | Only for a read of one table; otherwise no estimate. |
| JSON columns | Yes | A `LONGTEXT` column with its own `json_valid` check is shown as JSON in table tabs and console results, and copied and exported as JSON. |
| Invisible columns | Yes | Marked `invisible` in the structure and named in a table tab. `Space r u` reads them too (off by default, kept per tab; a new tab starts from the last choice), and copies and exports then carry them. |
| Cancel a running statement | Partly | Needs `performance_schema` on, which is off by default; otherwise the tab's connection is closed instead. |
| Server monitor | Yes | Server, sessions, counters, lock waits and replication ([Server monitor](monitoring.md#mariadb)). |
| Cancel or end sessions from the monitor | Yes | As on MySQL. With `performance_schema` off, which is the default, a running statement is still cancelled (by its query id) but a session is not ended ([Server monitor](monitoring.md#mariadb)). |
