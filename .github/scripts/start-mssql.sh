#!/usr/bin/env bash
# Starts the SQL Server of an `integration (SQL Server)` CI job and loads dev/init-mssql/*.sql
# into it (load-mssql-test-db.sh), as dev/docker-compose.yml's `sqlserver` service is loaded.
# The sqlcmd it found is the job's MSSQL_SQLCMD.
# The Developer edition: licensed for development and test, which CI's tests are.
#   start-mssql.sh <image> <host port> [<container name>]
set -euo pipefail
image=$1
port=$2
name=${3:-zz_datarig_mssql}
password=Datarig-sa-1
docker run -d --name "$name" -p "127.0.0.1:$port:1433" \
  -e ACCEPT_EULA=Y -e MSSQL_PID=Developer -e "MSSQL_SA_PASSWORD=$password" "$image"
# The first start sets the server up (a minute or so): wait until sa can log in.
sqlcmd=
for _ in $(seq 1 120); do
  for s in /opt/mssql-tools18/bin/sqlcmd /opt/mssql-tools/bin/sqlcmd; do
    if docker exec "$name" "$s" -C -S localhost -U sa -P "$password" -Q 'SELECT 1' -b >/dev/null 2>&1; then
      sqlcmd=$s
      break 2
    fi
  done
  sleep 2
done
if [ -z "$sqlcmd" ]; then
  echo "SQL Server did not take a login within four minutes (or the image has no sqlcmd)" >&2
  docker logs "$name" | tail -50 >&2
  exit 1
fi
echo "::notice title=sqlcmd ($image)::$sqlcmd"
# The job's later steps use the same one.
if [ -n "${GITHUB_ENV:-}" ]; then
  echo "MSSQL_SQLCMD=$sqlcmd" >> "$GITHUB_ENV"
fi
docker exec "$name" "$sqlcmd" -C -S localhost -U sa -P "$password" -h -1 -W -Q \
  "SET NOCOUNT ON; SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128)), CAST(SERVERPROPERTY('Edition') AS nvarchar(128))"
MSSQL_SA_PASSWORD=$password bash .github/scripts/load-mssql-test-db.sh "$name"
