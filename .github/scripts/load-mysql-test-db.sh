#!/usr/bin/env bash
# Loads dev/init-mysql/*.sql into the MySQL service container of a CI job (the first argument),
# as the dev compose file's container does on its first start, with the container's own client.
set -euo pipefail
container=$1
# The default of 100 MB is written over many times a minute by the tests that run side by side. The server then stops
# every write until its pages are on the disk (MY-014084 in its log), and tests that go by the clock fail.
docker exec -i "$container" mysql -uroot -pdatarig-root -e "SET GLOBAL innodb_redo_log_capacity = 2147483648"
for f in dev/init-mysql/*.sql; do
  echo "loading $f"
  docker exec -i "$container" mysql -uroot -pdatarig-root --default-character-set=utf8mb4 < "$f"
done
