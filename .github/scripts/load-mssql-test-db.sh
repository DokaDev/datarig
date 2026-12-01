#!/usr/bin/env bash
# Loads dev/init-mssql/*.sql into a running SQL Server container, with the sqlcmd the image
# ships (its path is printed: /opt/mssql-tools18 on 2022 and 2025, /opt/mssql-tools before).
# SQL Server images have no docker-entrypoint-initdb.d, so CI's start-mssql.sh and the dev
# service both load with this. The sa password is MSSQL_SA_PASSWORD (Datarig-sa-1 by default,
# as dev/docker-compose.yml and CI set it).
#   load-mssql-test-db.sh <container>
set -euo pipefail
name=$1
password=${MSSQL_SA_PASSWORD:-Datarig-sa-1}
sqlcmd=$(docker exec "$name" sh -c \
  'for s in /opt/mssql-tools18/bin/sqlcmd /opt/mssql-tools/bin/sqlcmd; do [ -x "$s" ] && { echo "$s"; exit 0; }; done; command -v sqlcmd || exit 1') || {
  echo "no sqlcmd in $name" >&2
  exit 1
}
echo "sqlcmd: $sqlcmd"
for f in dev/init-mssql/*.sql; do
  echo "loading $f"
  docker cp "$f" "$name:/tmp/datarig-init.sql"
  # -C: trust the server's own certificate (a local login); -b: fail on the first error.
  docker exec "$name" "$sqlcmd" -C -S localhost -U sa -P "$password" -b -i /tmp/datarig-init.sql
done
# The copy belongs to root (docker cp), the server runs as mssql.
docker exec -u 0 "$name" rm -f /tmp/datarig-init.sql
