//! Read-only profiles on a real SQL Server (2022 and 2025 in CI's `integration (SQL Server)`
//! jobs): a session opens only when the login's permissions prove it can write nothing, and then
//! runs reads alone; each kind of permission that writes refuses it, with the fact that did.
//!
//! `DATARIG_TEST_MSSQL_URL` and `DATARIG_TEST_MSSQL_ADMIN_URL` as for `integration_mssql.rs`;
//! unset, each test prints `SKIPPED` (with `DATARIG_REQUIRE_MSSQL=1` it fails instead). The
//! administrator makes a login `zz_ro_<pid>`, databases `zz_ro_<pid>` and `zz_ro2_<pid>` (and
//! for one case a linked server `zz_ro_link_<pid>`), and drops them all after each test. The
//! tests run one at a time ([`SERIAL`]): a linked server is the whole server's.

use datarig_core::driver::{
    ApplyError, ApplyTx, ConnectOptions, DbCommand, DbError, DbEvent, Driver, PagingMode, Session, SessionRole, TxRule,
};
use datarig_core::profile::ConnectionConfig;
use datarig_driver_mssql::MssqlDriver;
use std::io::Write;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// Held by each test while it runs.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const PASSWORD: &str = "Zz-ro-pw-1";

fn admin_url(test: &str) -> Option<String> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    match (var("DATARIG_TEST_MSSQL_URL"), var("DATARIG_TEST_MSSQL_ADMIN_URL")) {
        (Some(_), Some(admin)) => Some(admin),
        _ => {
            if std::env::var("DATARIG_REQUIRE_MSSQL").is_ok_and(|v| v == "1") {
                panic!(
                    "DATARIG_TEST_MSSQL_URL and DATARIG_TEST_MSSQL_ADMIN_URL must be set when DATARIG_REQUIRE_MSSQL=1"
                );
            }
            let _ = writeln!(std::io::stderr(), "SKIPPED {test}: see integration_mssql.rs for the server to start");
            None
        }
    }
}

fn profile(url: &str) -> ConnectionConfig {
    ConnectionConfig {
        name: "zz_mssql".into(),
        driver: "sqlserver".into(),
        dsn: Some(url.to_string()),
        sslmode: "require".into(),
        ..ConnectionConfig::default()
    }
}

async fn next(rx: &mut UnboundedReceiver<DbEvent>) -> DbEvent {
    tokio::time::timeout(Duration::from_secs(60), rx.recv()).await.expect("an event in time").expect("an event")
}

/// A session of `role` of `url`, read-only or not: open, or why it did not.
async fn open(url: &str, role: SessionRole, read_only: bool) -> Result<(Session, UnboundedReceiver<DbEvent>), DbError> {
    let (events, mut rx) = unbounded_channel();
    let mut opts = ConnectOptions::new(100, role, "zz-ro");
    opts.read_only = read_only;
    let session = MssqlDriver.connect(&profile(url), role, opts, events);
    loop {
        match next(&mut rx).await {
            DbEvent::Connected => return Ok((session, rx)),
            DbEvent::ConnectFailed { error, .. } => return Err(error),
            _ => {}
        }
    }
}

/// Runs `sql` on `session`: its answer's error, if any.
async fn run(session: &Session, rx: &mut UnboundedReceiver<DbEvent>, id: u64, sql: &str) -> Result<(), DbError> {
    session.send(DbCommand::Execute {
        id,
        statements: vec![sql.to_string()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    });
    loop {
        match next(rx).await {
            DbEvent::Done { id: i, .. } | DbEvent::Page { id: i, .. } if i == id => return Ok(()),
            DbEvent::Failed { id: i, error, .. } if i == id => return Err(error),
            _ => {}
        }
    }
}

/// `url` with another login, password and database.
fn as_login(url: &str, user: &str, db: &str) -> String {
    let (_, rest) = url.split_once("://").expect("a URL");
    let (_, server) = rest.rsplit_once('@').expect("a URL with a login");
    let (server, _) = server.split_once('/').unwrap_or((server, ""));
    format!("mssql://{user}:{PASSWORD}@{server}/{db}")
}

/// The administrator's statements, each a batch of its own, which must succeed.
async fn admin(url: &str, batches: &[String]) {
    let (session, mut rx) = open(url, SessionRole::Query, false).await.expect("the administrator connects");
    for (id, sql) in (1u64..).zip(batches) {
        if let Err(e) = run(&session, &mut rx, id, sql).await {
            panic!("{sql}: {e:?}");
        }
    }
    session.close();
}

/// The login, its databases and what the cases make, by the test's process.
struct Names {
    login: String,
    db: String,
    db2: String,
    link: String,
}

impl Names {
    fn new() -> Self {
        let pid = std::process::id();
        Self {
            login: format!("zz_ro_{pid}"),
            db: format!("zz_ro_{pid}"),
            db2: format!("zz_ro2_{pid}"),
            link: format!("zz_ro_link_{pid}"),
        }
    }

    /// Drops everything the tests make, when there.
    fn drop_all(&self) -> Vec<String> {
        let Self { login, db, db2, link } = self;
        vec![
            format!(
                "IF EXISTS (SELECT 1 FROM sys.servers WHERE name = N'{link}') EXEC sp_dropserver N'{link}', 'droplogins'"
            ),
            format!(
                "IF DB_ID(N'{db}') IS NOT NULL BEGIN ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}] END"
            ),
            format!(
                "IF DB_ID(N'{db2}') IS NOT NULL BEGIN ALTER DATABASE [{db2}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db2}] END"
            ),
            format!("IF SUSER_ID(N'{login}') IS NOT NULL DROP LOGIN [{login}]"),
        ]
    }

    /// A login whose only permission that is not the server's default is `db_datareader` in its
    /// database, with a table, a procedure that writes, a schema and a role to grant to.
    fn make(&self) -> Vec<String> {
        let Self { login, db, .. } = self;
        let mut out = self.drop_all();
        out.extend([
            format!("CREATE DATABASE [{db}]"),
            format!(
                "CREATE LOGIN [{login}] WITH PASSWORD = N'{PASSWORD}', CHECK_POLICY = OFF, DEFAULT_DATABASE = [{db}]"
            ),
        ]);
        out
    }

    /// The batches that make the login's database, run in it.
    fn in_db(&self) -> Vec<String> {
        let login = &self.login;
        vec![
            format!("CREATE USER [{login}] FOR LOGIN [{login}]"),
            format!("ALTER ROLE db_datareader ADD MEMBER [{login}]"),
            "CREATE TABLE dbo.zz_t (id int NOT NULL CONSTRAINT zz_t_pk PRIMARY KEY, n int NULL)".to_string(),
            "INSERT INTO dbo.zz_t VALUES (1, 1)".to_string(),
            "CREATE PROCEDURE dbo.zz_p AS UPDATE dbo.zz_t SET n = n + 1".to_string(),
            "CREATE SCHEMA zz_s".to_string(),
            "CREATE ROLE zz_r".to_string(),
            format!("ALTER ROLE zz_r ADD MEMBER [{login}]"),
        ]
    }
}

/// `body` with the login and its database made, everything dropped after, whatever `body` came
/// to.
async fn with_login(test: &str, body: impl AsyncFnOnce(&str, &Names, &str)) {
    let Some(admin_url) = admin_url(test) else { return };
    let _serial = SERIAL.lock().await;
    let names = Names::new();
    admin(&admin_url, &names.make()).await;
    // The administrator's session in the login's database.
    let (server, _) = admin_url.rsplit_once('/').expect("a URL with a database");
    admin(&format!("{server}/{}", names.db), &names.in_db()).await;
    let url = as_login(&admin_url, &names.login, &names.db);
    let result = futures::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(body(&url, &names, &admin_url))).await;
    admin(&admin_url, &names.drop_all()).await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// Why a read-only session of `url` does not open, the query and the metadata session alike:
/// a fact that refused each, as the error's log line says it. Where several do (a role gives many
/// permissions), the server may put another one first each time.
async fn refused(url: &str) -> Vec<String> {
    let mut said = Vec::new();
    for role in [SessionRole::Query, SessionRole::Meta] {
        match open(url, role, true).await {
            Err(e @ DbError::ReadOnlyWrites { .. }) => said.push(e.raw().into_owned()),
            Err(other) => panic!("{role:?}: refused with the fact: {other:?}"),
            Ok((s, _)) => {
                s.close();
                panic!("{role:?}: a read-only session opened");
            }
        }
    }
    said
}

/// A login with `db_datareader` alone (and what the server gives every login: `public`, `guest`
/// in `master`, `msdb` and `tempdb`) opens read-only, its query and metadata sessions; it reads,
/// and a write, a procedure's call and an edit's Apply are refused before they are sent.
#[tokio::test]
async fn a_login_that_only_reads_opens_read_only_and_runs_reads_alone() {
    with_login("a_login_that_only_reads_opens_read_only_and_runs_reads_alone", async |url, _, _| {
        let (meta, _meta_rx) = open(url, SessionRole::Meta, true).await.expect("the metadata session opens");
        meta.close();
        let (s, mut rx) = open(url, SessionRole::Query, true).await.expect("the query session opens");
        run(&s, &mut rx, 1, "SELECT n FROM dbo.zz_t").await.expect("a read runs");
        for (id, sql) in
            [(2, "UPDATE dbo.zz_t SET n = 2"), (3, "EXEC dbo.zz_p"), (4, "SELECT 1 INTO #zz FROM dbo.zz_t")]
        {
            assert_eq!(run(&s, &mut rx, id, sql).await, Err(DbError::ReadWriteRefused), "{sql}");
        }
        s.send(DbCommand::ApplyEdits { id: 5, steps: Vec::new(), tx: ApplyTx::Commit });
        loop {
            if let DbEvent::Applied { id: 5, result } = next(&mut rx).await {
                let failure = result.expect_err("refused");
                assert_eq!(failure.why, ApplyError::Db(DbError::ReadWriteRefused));
                break;
            }
        }
        s.close();
    })
    .await;
}

/// Each kind of permission that writes refuses a read-only session, named in the refusal: a
/// fixed role that writes, a grant on a procedure to a role of the login's, a grant on a schema,
/// a schema the login owns, `IMPERSONATE`, a server role, `IMPERSONATE` on a login, a linked
/// server, and the owner's role in another database the login may open. Each is taken back
/// before the next, and the login opens read-only again.
#[tokio::test]
async fn each_permission_that_writes_refuses_a_read_only_session() {
    with_login("each_permission_that_writes_refuses_a_read_only_session", async |url, n, admin_url| {
        let (server, _) = admin_url.rsplit_once('/').expect("a URL with a database");
        let in_db = format!("{server}/{}", n.db);
        let login = &n.login;
        let cases: Vec<(&str, Vec<String>, Vec<String>, String)> = vec![
            (
                "db_datawriter",
                vec![format!("ALTER ROLE db_datawriter ADD MEMBER [{login}]")],
                vec![format!("ALTER ROLE db_datawriter DROP MEMBER [{login}]")],
                "database permission".into(),
            ),
            (
                "db_ddladmin",
                vec![format!("ALTER ROLE db_ddladmin ADD MEMBER [{login}]")],
                vec![format!("ALTER ROLE db_ddladmin DROP MEMBER [{login}]")],
                "database permission".into(),
            ),
            (
                "db_owner",
                vec![format!("ALTER ROLE db_owner ADD MEMBER [{login}]")],
                vec![format!("ALTER ROLE db_owner DROP MEMBER [{login}]")],
                "database permission".into(),
            ),
            (
                "EXECUTE on a procedure",
                vec!["GRANT EXECUTE ON dbo.zz_p TO zz_r".into()],
                vec!["REVOKE EXECUTE ON dbo.zz_p FROM zz_r".into()],
                "grant EXECUTE on OBJECT_OR_COLUMN dbo.zz_p".into(),
            ),
            (
                "INSERT on a schema",
                vec!["GRANT INSERT ON SCHEMA::dbo TO zz_r".into()],
                vec!["REVOKE INSERT ON SCHEMA::dbo FROM zz_r".into()],
                "grant INSERT on SCHEMA dbo".into(),
            ),
            (
                "an owned schema",
                vec![format!("ALTER AUTHORIZATION ON SCHEMA::zz_s TO [{login}]")],
                vec!["ALTER AUTHORIZATION ON SCHEMA::zz_s TO dbo".into()],
                "owned zz_s".into(),
            ),
            (
                "IMPERSONATE on a user",
                vec![format!("GRANT IMPERSONATE ON USER::dbo TO [{login}]")],
                vec![format!("REVOKE IMPERSONATE ON USER::dbo FROM [{login}]")],
                "grant IMPERSONATE on DATABASE_PRINCIPAL dbo".into(),
            ),
        ];
        for (what, give, take, said) in cases {
            admin(&in_db, &give).await;
            let why = refused(url).await;
            assert!(why.iter().all(|w| w.contains(&said) && w.contains(&n.db)), "{what}: {why:?}");
            admin(&in_db, &take).await;
        }
        let server_cases: Vec<(&str, Vec<String>, Vec<String>, String)> = vec![
            (
                "a server role",
                vec![format!("ALTER SERVER ROLE dbcreator ADD MEMBER [{login}]")],
                vec![format!("ALTER SERVER ROLE dbcreator DROP MEMBER [{login}]")],
                "server".into(),
            ),
            (
                "IMPERSONATE on a login",
                vec![format!("GRANT IMPERSONATE ON LOGIN::sa TO [{login}]")],
                vec![format!("REVOKE IMPERSONATE ON LOGIN::sa FROM [{login}]")],
                "server grant IMPERSONATE on SERVER_PRINCIPAL".into(),
            ),
            (
                "a linked server",
                vec![format!(
                    "EXEC sp_addlinkedserver @server = N'{}', @srvproduct = N'', @provider = N'MSOLEDBSQL', @datasrc = N'localhost'",
                    n.link
                )],
                vec![format!("EXEC sp_dropserver N'{}', 'droplogins'", n.link)],
                format!("linked server {}", n.link),
            ),
            (
                "the owner of another database",
                vec![format!("CREATE DATABASE [{}]", n.db2), format!("ALTER AUTHORIZATION ON DATABASE::[{}] TO [{login}]", n.db2)],
                vec![format!(
                    "ALTER DATABASE [{0}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{0}]",
                    n.db2
                )],
                format!("in database {}", n.db2),
            ),
            (
                "a database it cannot see",
                vec![
                    format!("CREATE DATABASE [{}]", n.db2),
                    format!("EXEC (N'USE [{0}]; CREATE USER [{1}] FOR LOGIN [{1}]; ALTER ROLE db_owner ADD MEMBER [{1}]')", n.db2, login),
                    format!("DENY VIEW ANY DATABASE TO [{login}]"),
                ],
                vec![
                    format!("REVOKE VIEW ANY DATABASE FROM [{login}]"),
                    format!("ALTER DATABASE [{0}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{0}]", n.db2),
                ],
                "VIEW ANY DATABASE".into(),
            ),
        ];
        for (what, give, take, said) in server_cases {
            admin(admin_url, &give).await;
            let why = refused(url).await;
            assert!(why.iter().all(|w| w.contains(&said)), "{what}: {why:?}");
            admin(admin_url, &take).await;
        }
        // Everything taken back: it opens again.
        let (s, _rx) = open(url, SessionRole::Query, true).await.expect("read-only again");
        s.close();
    })
    .await;
}
