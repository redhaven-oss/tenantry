//! The gate of each tenant: its row of `tenant_gates`, beside its row of `tenants`. Only a create
//! and a delete write it. Work that enters a tenant reads its generation there, and a transaction
//! that wrote a tenant's rows asks it last, with `redhaven_tenant_contract::hold`, whether it may commit.
//!
//! A package of this binary submits `orders` twice, once marked as locked first. So each delete of
//! this binary deletes the rows of `orders` right after it locks the gate.

mod common;

use common::{
    Deployment, Note, Ticket, statements, tenant_id, tenant_migrations, ticket_migrations,
};
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, Driver, col, values};
use laravel::model::create;
use laravel::testing::prelude::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use redhaven_tenant_contract::{Current, Id, Reach, TenantTable, Work};
use redhaven_tenantry::{Error, TenantryServiceProvider, by, central, key, run, tenants};
use serde_json::json;

redhaven_tenant_contract::tenant_table!(TenantTable::new("orders", "tenant_id").locked_first());
redhaven_tenant_contract::tenant_table!(TenantTable::new("orders", "tenant_id"));

laravel::db::migrations!(fn gate_migrations = "tests/migrations/gates");

/// An application in one database, in a test's transaction. `tickets` and `replies` are its tenant
/// tables, and `orders` is a table of a package.
fn in_one_database() -> Application {
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .tenant_model::<Ticket>()
        .tenant_table("replies");
    common::configure()
        .with_migrations(ticket_migrations())
        .with_migrations(gate_migrations())
        .with_errors(|errors, _| {
            errors.report_all(|error| REPORTED.lock().unwrap().push(format!("{error:#}")));
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// Each error that an application of this binary reported. The tests run at the same moment, so
/// each test reads the errors of its own tenants.
static REPORTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// An application whose tenants each have a database of their own.
fn with_databases() -> Application {
    common::with_provider(TenantryServiceProvider::new().tenant_database(tenant_migrations()))
}

/// An application without the `tenants` table: it names a tenant table, and has neither a
/// resolver nor a database for each tenant.
fn without_the_tenants_table() -> Application {
    common::with_provider(TenantryServiceProvider::new().tenant_table("orders"))
}

/// What `redhaven_tenant_contract::hold` gives last in a transaction, or the text of its error.
async fn hold_last() -> laravel::Result<Result<Reach, String>> {
    db::transaction(async |_| Ok(hold().await)).await
}

async fn hold() -> Result<Reach, String> {
    redhaven_tenant_contract::hold()
        .await
        .map_err(|error| error.to_string())
}

/// Runs `work` with `redhaven_tenant_contract::run` in `current`, and returns what it gave and what the
/// work saw: the tenant's ID, or `central`, and the key of `greeting`.
async fn visit(
    current: Current,
) -> laravel::Result<(Result<Reach, String>, Option<(String, String)>)> {
    let seen = Arc::new(Mutex::new(None));
    let work: Work = Box::pin({
        let seen = Arc::clone(&seen);
        async move {
            let scope = match redhaven_tenant_contract::current() {
                Current::Tenant(id) => id.to_string(),
                Current::Central => "central".to_owned(),
                _ => "outside".to_owned(),
            };
            *seen.lock().unwrap() = Some((scope, key("greeting")));
        }
    });
    let reached = redhaven_tenant_contract::run(current, work).await;

    let seen = seen.lock().unwrap().clone();
    Ok((reached.map_err(|error| error.to_string()), seen))
}

fn in_tenant(id: &str) -> Current {
    Current::Tenant(Id::from(id))
}

/// The generation of each gate, by the tenant's ID.
async fn gates() -> laravel::Result<Vec<(String, Option<String>)>> {
    #[derive(db::FromRow)]
    struct Gate {
        id: String,
        generation: Option<String>,
    }

    let gates = central(|| db::table("tenant_gates").order_by("id").get::<Gate>()).await?;
    Ok(gates
        .into_iter()
        .map(|gate| (gate.id, gate.generation))
        .collect())
}

/// The generation of each row of `tenants`, by the tenant's ID.
async fn generations() -> laravel::Result<Vec<(String, Option<String>)>> {
    #[derive(db::FromRow)]
    struct Generation {
        id: String,
        generation: Option<String>,
    }

    let rows = central(|| {
        db::table("tenants")
            .select(["id", "generation"])
            .order_by("id")
            .get::<Generation>()
    });
    Ok(rows
        .await?
        .into_iter()
        .map(|row| (row.id, row.generation))
        .collect())
}

#[laravel::test(app = in_one_database)]
async fn a_create_writes_the_gate_with_the_generation_of_the_tenant(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    let gates = gates().await?;
    assert_eq!(gates, generations().await?);
    assert_eq!(gates.len(), 1);
    assert!(
        gates[0]
            .1
            .as_ref()
            .is_some_and(|generation| generation.len() == 26)
    );
    Ok(())
}

/// The second create fails at the insert of its domain, after the inserts of its row and its gate,
/// in one transaction.
#[laravel::test(app = in_one_database)]
async fn a_failed_create_leaves_neither_row(_app: Application) -> laravel::Result<()> {
    tenants::create()
        .id(tenant_id("globex"))
        .domain("taken.test")
        .await?;

    let error = tenants::create()
        .id(tenant_id("acme"))
        .domain("taken.test")
        .await
        .unwrap_err();

    assert!(
        matches!(error.downcast_ref(), Some(Error::DomainTaken { .. })),
        "{error:#}"
    );
    let ids = |rows: Vec<(String, Option<String>)>| -> Vec<String> {
        rows.into_iter().map(|(id, _)| id).collect()
    };
    assert_eq!(ids(gates().await?), ["globex"]);
    assert_eq!(ids(generations().await?), ["globex"]);
    Ok(())
}

/// The gate's foreign key has no `ON DELETE` action, so a delete of a tenant's row by hand fails
/// while its gate stays.
#[laravel::test(app = in_one_database)]
async fn a_stray_delete_of_a_tenant_with_a_gate_fails_with_a_foreign_key_error(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    let stray = central(|| db::table("tenants").filter(col("id").eq("acme")).delete());
    let error = stray.await.unwrap_err();

    assert!(db::is_foreign_key_violation(&error), "{error:#}");
    let server = error
        .downcast_ref::<db::DatabaseError>()
        .and_then(db::DatabaseError::as_server_error)
        .expect("the server's error");
    match db::default_connection()?.driver() {
        Driver::Postgres => assert_eq!(server.code.as_deref(), Some("23503")),
        Driver::MySql | Driver::MariaDb => assert_eq!(server.mysql_errno, Some(1451)),
        Driver::Sqlite => assert_eq!(server.code.as_deref(), Some("787")),
    }
    Ok(())
}

/// Entry reads the generation from the gate. A row of `tenants` without a gate, as only a change
/// by hand leaves, names no tenant there, so its work gets no generation in its keys.
#[laravel::test(app = in_one_database)]
async fn an_entry_of_an_id_without_a_gate_row_finds_no_tenant(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    let by_hand =
        values! { id: "globex", data: &json!({}), generation: "01jf3k5f0v8xg1m7c9q2r4t6yw" };
    central(|| db::table("tenants").insert(by_hand)).await?;
    let greeting = || async { Ok(key("greeting")) };

    assert_eq!(
        run(tenant_id("globex"), greeting).await?,
        "tenant:globex:greeting"
    );
    let acme = gates().await?[0].1.clone().expect("acme's generation");
    assert_eq!(
        run(tenant_id("acme"), greeting).await?,
        format!("tenant:acme:{acme}:greeting")
    );
    Ok(())
}

/// An application in one database, in the `production` environment, so that each statement
/// commits.
fn deployed(deployment: &Deployment) -> Application {
    deployed_at(deployment, Level::Default)
}

/// `deployed`, whose transactions run at `level`, and whose waits for a lock end after 5 seconds.
/// `items` is a tenant table too.
fn deployed_at(deployment: &Deployment, level: Level) -> Application {
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .tenant_model::<Ticket>()
        .tenant_table("replies")
        .tenant_table("items");
    let statements = level.statements(deployment);
    deployment
        .configure()
        .with_migrations(ticket_migrations())
        .with_migrations(gate_migrations())
        .with_config(move |config, _| {
            let app = config.database.connections.get_mut("app").unwrap();
            for statement in &statements {
                *app = app.clone().initialize(*statement);
            }
        })
        .with_errors(|errors, _| {
            errors.report_all(|error| REPORTED.lock().unwrap().push(format!("{error:#}")));
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create()
}

/// The server of `TENANTRY_TEST_DATABASE`: `postgres`, `mysql`, or `mariadb`. `None` is SQLite.
fn engine(deployment: &Deployment) -> Option<&'static str> {
    let scheme = deployment.server.as_deref()?.split(':').next()?;
    ["postgres", "mysql", "mariadb"]
        .into_iter()
        .find(|engine| *engine == scheme)
}

/// The level of each transaction of a test's application. `Snapshot` is REPEATABLE READ with
/// MariaDB's `innodb_snapshot_isolation` on, its default since 11.6. SQLite has one level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Default,
    ReadCommitted,
    RepeatableRead,
    Snapshot,
}

impl Level {
    fn each(deployment: &Deployment) -> Vec<Self> {
        match engine(deployment) {
            Some("mariadb") if has_snapshot_isolation(deployment) => {
                vec![Self::ReadCommitted, Self::RepeatableRead, Self::Snapshot]
            }
            Some(_) => vec![Self::ReadCommitted, Self::RepeatableRead],
            None => vec![Self::Default],
        }
    }

    fn statements(self, deployment: &Deployment) -> Vec<&'static str> {
        let postgres = match self {
            Self::Default => return Vec::new(),
            Self::ReadCommitted => {
                "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL READ COMMITTED"
            }
            _ => "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL REPEATABLE READ",
        };
        let innodb = match self {
            Self::ReadCommitted => "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED",
            _ => "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
        };
        let snapshots = match self {
            Self::Snapshot => "SET SESSION innodb_snapshot_isolation = ON",
            _ => "SET SESSION innodb_snapshot_isolation = OFF",
        };
        match engine(deployment) {
            Some("postgres") => vec![postgres, "SET lock_timeout = '5s'"],
            Some("mariadb") if has_snapshot_isolation(deployment) => vec![
                innodb,
                "SET SESSION innodb_lock_wait_timeout = 5",
                snapshots,
            ],
            Some(_) => vec![innodb, "SET SESSION innodb_lock_wait_timeout = 5"],
            None => Vec::new(),
        }
    }
}

static HAS_SNAPSHOT_ISOLATION: OnceLock<bool> = OnceLock::new();

/// Whether the MariaDB server of the test has `innodb_snapshot_isolation`: 10.6.18, 10.11.8,
/// 11.4.2, and each later release have it. The test asks once, in an application and on a thread
/// of its own, since a deployment is built outside both.
fn has_snapshot_isolation(deployment: &Deployment) -> bool {
    *HAS_SNAPSHOT_ISOLATION.get_or_init(|| {
        let app = deployment.configure().create();
        let asked = std::thread::scope(|scope| {
            let asks = scope.spawn(|| {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                runtime.expect("a runtime").block_on(app.scope(async || {
                    let server = deployment.server().expect("a MariaDB server");
                    let has = "SELECT COUNT(*) FROM information_schema.GLOBAL_VARIABLES WHERE \
                               VARIABLE_NAME = 'INNODB_SNAPSHOT_ISOLATION'";
                    let has = server.query(has).scalar::<i64>().await;
                    server.close().await;
                    has
                }))
            });
            asks.join().expect("the question of the server's variables")
        });
        asked.expect("the server's variables") == Some(1)
    })
}

/// Runs `test` at each level of the server, each on databases of its own: those of
/// `deployments`, in the order of `Level`.
async fn at_each_level(
    deployments: [Deployment; 4],
    test: impl AsyncFn(&Deployment, Level) -> laravel::Result<()>,
) -> laravel::Result<()> {
    let levels = [
        Level::Default,
        Level::ReadCommitted,
        Level::RepeatableRead,
        Level::Snapshot,
    ];
    let each = Level::each(&deployments[0]);
    for (level, deployment) in levels.into_iter().zip(&deployments) {
        if !each.contains(&level) {
            continue;
        }
        let app = deployed_at(deployment, level);
        let test = async |_| test(deployment, level).await;
        deployment.run(app, test).await?;
    }

    Ok(())
}

/// What the writer of a test writes in its transaction, before it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Writes {
    Nothing,
    Item,
    Reply,
    TicketAndItem,
}

async fn write(writes: Writes) -> laravel::Result<()> {
    let item = || {
        let id: String = redhaven_tenantry::id()?;
        let item = values! { tenant_id: id, body: "late" };
        Ok::<_, laravel::Error>(db::table("items").insert(item))
    };
    match writes {
        Writes::Nothing => {}
        Writes::Item => item()?.await.map(drop)?,
        Writes::Reply => {
            let ticket = "SELECT MIN(id) FROM tickets WHERE tenant_id = 'acme'";
            let ticket = db::default_connection()?.query(ticket).scalar::<i64>();
            let reply = values! { tenant_id: "acme", ticket_id: ticket.await?, body: "late" };
            db::table("replies").insert(reply).await?;
        }
        Writes::TicketAndItem => {
            create!(Ticket { subject: "late" }).await?;
            item()?.await?;
        }
    }
    Ok(())
}

/// What a writer of `acme` got: its hold, and how long the hold took.
type Written = laravel::Result<(Reach, Duration)>;

/// A writer of `acme`, as background work of a package writes: a transaction that writes, holds
/// last, tells `held`, waits for `commit`, and commits on `Yes`. Else it rolls back.
async fn writer(writes: Writes, held: Option<&Notify>, commit: Option<&Notify>) -> Written {
    let in_acme = run(tenant_id("acme"), || async {
        let mut transaction = db::begin().await?;
        let written = transaction
            .scope(async |_| {
                write(writes).await?;
                let started = Instant::now();
                let reach = hold().await.map_err(failed)?;
                Ok((reach, started.elapsed()))
            })
            .await;
        if let Some(held) = held {
            held.notify_one();
        }
        let Ok((reach, waited)) = written else {
            transaction.rollback().await?;
            return written;
        };
        if let Some(commit) = commit {
            after(commit).await?;
        }
        if reach == Reach::Yes {
            transaction.commit().await?;
        } else {
            transaction.rollback().await?;
        }
        Ok((reach, waited))
    });

    in_acme.await
}

/// A writer of `acme` inside a transaction of the application: it writes a ticket, waits for
/// `ready`, then writes an item in a savepoint and holds last there. The savepoint rolls back unless
/// the hold gives `Yes`. The application's transaction tells `held`, and commits after `commit`.
async fn joined_writer(
    ready: impl Future<Output = laravel::Result<()>>,
    held: Option<&Notify>,
    commit: Option<&Notify>,
) -> Written {
    let in_acme = run(tenant_id("acme"), || async {
        let mut application = db::begin().await?;
        let written = application
            .scope(async |application| {
                create!(Ticket { subject: "joined" }).await?;
                ready.await?;
                let mut savepoint = application.begin().await?;
                let held = savepoint
                    .scope(async |_| {
                        write(Writes::Item).await?;
                        let started = Instant::now();
                        let reach = hold().await.map_err(failed)?;
                        Ok((reach, started.elapsed()))
                    })
                    .await?;
                if held.0 == Reach::Yes {
                    savepoint.commit().await?;
                } else {
                    savepoint.rollback().await?;
                }
                Ok(held)
            })
            .await;
        if let Some(held) = held {
            held.notify_one();
        }
        if let Some(commit) = commit {
            after(commit).await?;
        }
        let held = match written {
            Ok(held) => held,
            Err(error) => {
                application.rollback().await?;
                return Err(error);
            }
        };
        application.commit().await?;
        Ok(held)
    });

    in_acme.await
}

fn failed(error: String) -> laravel::Error {
    laravel::Error::new(500, std::io::Error::other(error))
}

/// `acme` with a ticket, a reply, an item, and an order, and `globex` with the same, beside it.
async fn acme_and_globex() -> laravel::Result<()> {
    for id in ["acme", "globex"] {
        tenants::create().id(tenant_id(id)).await?;
        run(tenant_id(id), || async {
            common::write_ticket().await?;
            let item = values! { tenant_id: id, body: id };
            db::table("items").insert(item).await?;
            Ok(())
        })
        .await?;
        let order = values! { tenant_id: id, total: 1 };
        central(|| db::table("orders").insert(order)).await?;
    }
    Ok(())
}

/// The rows of `acme` that stay, in each table that holds them, and the rows of `globex`.
async fn rows_of_acme_and_globex() -> laravel::Result<[u64; 2]> {
    let mut rows = [0, 0];
    for (at, id) in ["acme", "globex"].into_iter().enumerate() {
        for (table, column) in [
            ("tickets", "tenant_id"),
            ("replies", "tenant_id"),
            ("items", "tenant_id"),
            ("orders", "tenant_id"),
            ("domains", "tenant_id"),
            ("tenant_gates", "id"),
            ("tenants", "id"),
        ] {
            let of_the_tenant = central(|| db::table(table).filter(col(column).eq(id)).count());
            rows[at] += of_the_tenant.await?;
        }
    }
    Ok(rows)
}

/// A connection of its own to the application's database, as the work of another process has.
fn other_work() -> laravel::Result<db::Connection> {
    let mut config = db::default_connection()?.configuration().clone();
    config.max_connections = 1;

    db::manager().connect(config)
}

/// Other work that holds the item of `acme` until it commits. A delete of `acme` waits there, at
/// the first table that it deletes after it locks the gate and the row of `acme`.
async fn hold_the_item_of_acme(work: &db::Connection) -> laravel::Result<db::Transaction<'static>> {
    let mut held = work.begin().await?;
    let item = "SELECT id FROM items WHERE tenant_id = 'acme' FOR UPDATE";
    central(|| held.query(item).select()).await?;
    Ok(held)
}

/// Tells when a statement that `at` picks reaches the database.
fn at(at: fn(&str) -> bool) -> Arc<Notify> {
    let reached = Arc::new(Notify::new());
    db::manager().before_executing({
        let reached = Arc::clone(&reached);
        move |query| {
            if at(&query.sql.to_ascii_lowercase()) {
                reached.notify_one();
            }
            Ok(())
        }
    });
    reached
}

/// Waits for `notify`, and fails after 20 seconds, so that a test that fails ends.
async fn after(notify: &Notify) -> laravel::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), notify.notified())
        .await
        .map_err(|_| failed("the other work never got there".to_owned()))
}

/// Waits until the statement reached the database, and a while longer, so that it waits for its
/// lock there.
async fn waits_at(reached: &Notify) -> laravel::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), reached.notified())
        .await
        .map_err(|_| failed("the statement never ran".to_owned()))?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    Ok(())
}

fn deletes_the_items(sql: &str) -> bool {
    sql.starts_with("delete") && sql.contains("items")
}

fn deletes_the_orders(sql: &str) -> bool {
    sql.starts_with("delete") && sql.contains("orders")
}

/// The first lock of a delete: on PostgreSQL its advisory lock, and elsewhere its lock of the
/// gate.
fn locks_the_gate(sql: &str) -> bool {
    let gate =
        sql.starts_with("select") && sql.contains("tenant_gates") && sql.contains("for update");
    gate || sql.contains("pg_advisory_xact_lock(")
}

/// A statement of a delete that waits for a writer that holds: its lock of the gate, or on MySQL
/// and MariaDB the update that takes the tenant down, which waits for the share lock of a foreign
/// key on the tenant's row.
fn waits_for_the_writer(sql: &str) -> bool {
    let down = sql.starts_with("update") && sql.contains("tenants") && sql.contains("down");
    down || locks_the_gate(sql)
}

/// The statement of a delete that waits for the share lock of a ticket's foreign key on the
/// tenant's row: on PostgreSQL the lock of the row, after the gate, and on MySQL and MariaDB the
/// update that takes the tenant down, before the gate.
fn waits_for_the_tickets_key(sql: &str) -> bool {
    let row = sql.starts_with("select") && sql.contains("tenants") && sql.contains("for update");
    let down = sql.starts_with("update") && sql.contains("tenants") && sql.contains("down");
    down || row && !sql.contains("tenant_gates")
}

/// Counts the runs of each delete's transaction: each run locks the tenant's gate first.
fn runs_of_the_delete() -> Arc<AtomicUsize> {
    let runs = Arc::new(AtomicUsize::new(0));
    db::manager().before_executing({
        let runs = Arc::clone(&runs);
        move |query| {
            let builder_quotes_it = ["`tenant_gates`", "\"tenant_gates\""];
            let gate = builder_quotes_it
                .iter()
                .any(|gate| query.sql.contains(gate));
            let lock = query.sql.starts_with("select") && !query.sql.contains("limit");
            if gate && lock && query.sql.contains("generation") {
                runs.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        }
    });
    runs
}

const AT_ONCE: Duration = Duration::from_secs(1);

/// An application of the release before has tenants and no `tenant_gates`. Its `migrate` gives a
/// new generation to each tenant without one, creates the table, and gives each tenant its gate,
/// with the generation of its row.
#[laravel::test]
async fn after_migrate_every_tenant_has_a_gate_with_its_generation() -> laravel::Result<()> {
    let deployment = Deployment::new("gates_backfill");
    let test = async |app: Application| {
        tenants::create().id(tenant_id("acme")).await?;
        let application = db::default_connection()?;
        let gates_of_this_release = "2026_12_20_000000_create_tenant_gates_table";
        central(|| async {
            application.schema().drop("tenant_gates").await?;
            let migrations = application.table("migrations");
            let gate = migrations.filter(col("migration").eq(gates_of_this_release));
            gate.delete().await?;
            let earlier = [
                values! { id: "globex", data: &json!({}), generation: "01jf3k5f0v8xg1m7c9q2r4t6yw" },
                values! { id: "initech", data: &json!({}), generation: None::<String> },
            ];
            application.table("tenants").insert(earlier).await.map(drop)
        })
        .await?;

        app.command("migrate --force").await.assert_successful();

        let gates = gates().await?;
        assert_eq!(gates, generations().await?);
        let ids: Vec<&str> = gates.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["acme", "globex", "initech"]);
        assert_eq!(gates[1].1.as_deref(), Some("01jf3k5f0v8xg1m7c9q2r4t6yw"));
        let given = gates[2].1.as_deref().unwrap_or_default();
        assert_eq!(given.len(), 26, "{given}");
        assert_ne!(given, gates[0].1.as_deref().unwrap_or_default());
        Ok(())
    };

    deployment.run(deployed(&deployment), test).await
}

#[laravel::test(app = in_one_database)]
async fn hold_gives_yes_in_the_tenant_that_the_work_entered(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    assert_eq!(run(tenant_id("acme"), hold_last).await?, Ok(Reach::Yes));
    Ok(())
}

/// The work entered the tenant before the delete, and holds after it.
#[laravel::test(app = in_one_database)]
async fn hold_gives_gone_for_a_tenant_deleted_since_the_work_entered(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    let held = run(tenant_id("acme"), || async {
        tenants::delete(tenant_id("acme")).await?;
        hold_last().await
    });

    assert_eq!(held.await?, Ok(Reach::Gone));
    Ok(())
}

/// A tenant created again with the same ID has a new generation in its gate. Work that entered
/// the tenant before holds on the gate of another tenant.
#[laravel::test(app = in_one_database)]
async fn hold_gives_gone_for_a_tenant_created_again_since_the_work_entered(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    let first = gates().await?;

    let held = run(tenant_id("acme"), || async {
        tenants::delete(tenant_id("acme")).await?;
        tenants::create().id(tenant_id("acme")).await?;
        hold_last().await
    });

    assert_eq!(held.await?, Ok(Reach::Gone));
    let again = gates().await?;
    assert_ne!(first[0].1, again[0].1, "the same generation");
    assert_eq!(run(tenant_id("acme"), hold_last).await?, Ok(Reach::Yes));
    Ok(())
}

/// In one database, work as an ID that names no tenant still runs, and writes. No delete can
/// remove what it writes before a create, so it commits.
#[laravel::test(app = in_one_database)]
async fn hold_gives_yes_for_an_id_that_names_no_tenant(_app: Application) -> laravel::Result<()> {
    assert_eq!(run(tenant_id("globex"), hold_last).await?, Ok(Reach::Yes));
    Ok(())
}

/// Work that entered an ID with no tenant, before a create of that ID, holds on the gate of a
/// tenant that it didn't enter.
#[laravel::test(app = in_one_database)]
async fn hold_gives_gone_for_a_tenant_created_since_the_work_entered_its_id(
    _app: Application,
) -> laravel::Result<()> {
    let held = run(tenant_id("acme"), || async {
        tenants::create().id(tenant_id("acme")).await?;
        hold_last().await
    });

    assert_eq!(held.await?, Ok(Reach::Gone));
    Ok(())
}

/// Only a change by hand leaves a row of `tenants` without a gate. `hold` never gives `Yes` then,
/// and reports the fix.
#[laravel::test(app = in_one_database)]
async fn hold_gives_later_and_reports_a_committed_tenant_without_a_gate(
    _app: Application,
) -> laravel::Result<()> {
    let by_hand = values! { id: "ungated", data: &json!({}) };
    central(|| db::table("tenants").insert(by_hand)).await?;

    assert_eq!(
        run(tenant_id("ungated"), hold_last).await?,
        Ok(Reach::Later)
    );
    let reported = REPORTED.lock().unwrap().clone();
    let of_ungated: Vec<_> = reported
        .iter()
        .filter(|error| error.contains("`ungated`"))
        .collect();
    assert_eq!(
        of_ungated,
        [
            "the tenant `ungated` has no row in `tenant_gates`; code that inserts a `tenants` row by \
             hand, such as a seeder or a fixture, inserts its gate too: a row of `tenant_gates` with \
             the same `id` and `generation`, as `tenants::create` writes"
        ]
    );
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn hold_gives_an_error_outside_a_transaction(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    let held = run(tenant_id("acme"), || async { Ok(hold().await) }).await?;

    let error = held.unwrap_err();
    assert!(error.contains("outside a transaction"), "{error}");
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn hold_gives_an_error_outside_each_scope(_app: Application) -> laravel::Result<()> {
    let error = hold_last().await?.unwrap_err();

    assert!(error.contains("no tenant is active"), "{error}");
    Ok(())
}

/// The seam gives `Yes` in central work, and calls no tenancy package there.
#[laravel::test(app = in_one_database)]
async fn hold_gives_yes_in_central_work(_app: Application) -> laravel::Result<()> {
    assert_eq!(central(hold_last).await?, Ok(Reach::Yes));
    Ok(())
}

/// Without the `tenants` table, no delete of a tenant runs, so each transaction may commit.
#[laravel::test(app = without_the_tenants_table)]
async fn hold_gives_yes_without_sql_where_there_is_no_tenants_table(
    _app: Application,
) -> laravel::Result<()> {
    let held = run(tenant_id("acme"), || async {
        let statements = statements();
        let held = hold().await;
        Ok((held, statements.lock().unwrap().clone()))
    });

    let (held, sent) = held.await?;
    assert_eq!(held, Ok(Reach::Yes));
    assert!(sent.is_empty(), "{sent:?}");
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn run_enters_a_tenant_with_the_generation_of_its_gate(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    let generation = gates().await?[0].1.clone().unwrap();

    let (reached, seen) = visit(in_tenant("acme")).await?;

    assert_eq!(reached, Ok(Reach::Yes));
    let greeting = format!("tenant:acme:{generation}:greeting");
    assert_eq!(seen, Some(("acme".to_owned(), greeting)));
    Ok(())
}

/// In one database, work as a tenant needs no row, so work as an ID without a gate runs.
#[laravel::test(app = in_one_database)]
async fn run_runs_work_as_an_id_without_a_gate_in_one_database(
    _app: Application,
) -> laravel::Result<()> {
    let (reached, seen) = visit(in_tenant("globex")).await?;

    assert_eq!(reached, Ok(Reach::Yes));
    let greeting = "tenant:globex:greeting".to_owned();
    assert_eq!(seen, Some(("globex".to_owned(), greeting)));
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn run_runs_central_work_in_central(_app: Application) -> laravel::Result<()> {
    let (reached, seen) = visit(Current::Central).await?;

    assert_eq!(reached, Ok(Reach::Yes));
    assert_eq!(seen, Some(("central".to_owned(), "greeting".to_owned())));
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn run_refuses_work_outside_each_scope(_app: Application) -> laravel::Result<()> {
    let (reached, seen) = visit(Current::Outside).await?;

    let error = reached.unwrap_err();
    assert!(error.contains("no tenant is active"), "{error}");
    assert_eq!(seen, None);
    Ok(())
}

/// Text that isn't a tenant's ID of Tenantry names no tenant.
#[laravel::test(app = in_one_database)]
async fn run_gives_gone_for_an_id_that_tenantry_never_gives(
    _app: Application,
) -> laravel::Result<()> {
    let (reached, seen) = visit(in_tenant("Acme")).await?;

    assert_eq!(reached, Ok(Reach::Gone));
    assert_eq!(seen, None);
    Ok(())
}

#[laravel::test(app = without_the_tenants_table)]
async fn run_runs_work_as_a_tenant_without_the_tenants_table(
    _app: Application,
) -> laravel::Result<()> {
    let (reached, seen) = visit(in_tenant("acme")).await?;

    assert_eq!(reached, Ok(Reach::Yes));
    let greeting = "tenant:acme:greeting".to_owned();
    assert_eq!(seen, Some(("acme".to_owned(), greeting)));
    Ok(())
}

/// With a database for each tenant, the work runs on the tenant's database, which `run` opens.
/// An ID without a tenant has no database, so its work doesn't run.
#[laravel::test(app = with_databases)]
async fn run_runs_work_on_the_database_of_the_tenant(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    redhaven_tenantry::run(tenant_id("acme"), || create!(Note { body: "one" })).await?;
    let notes = Arc::new(Mutex::new(None));
    let work: Work = Box::pin({
        let notes = Arc::clone(&notes);
        async move {
            *notes.lock().unwrap() = Some(Note::query().count().await.unwrap());
            let connection = redhaven_tenant_contract::connection();
            assert_eq!(connection.as_deref(), Some("tenant_acme"));
        }
    });

    let reached = redhaven_tenant_contract::run(in_tenant("acme"), work).await;

    assert_eq!(reached.unwrap(), Reach::Yes);
    assert_eq!(*notes.lock().unwrap(), Some(1));
    let (reached, seen) = visit(in_tenant("globex")).await?;
    assert_eq!(reached, Ok(Reach::Gone));
    assert_eq!(seen, None);
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn connection_is_none_in_one_database(_app: Application) -> laravel::Result<()> {
    let connection = run(tenant_id("acme"), || async {
        Ok(redhaven_tenant_contract::connection())
    });

    assert_eq!(connection.await?, None);
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn connection_is_none_outside_a_tenant(_app: Application) -> laravel::Result<()> {
    assert_eq!(redhaven_tenant_contract::connection(), None);
    let in_central = central(|| async { redhaven_tenant_contract::connection() });
    assert_eq!(in_central.await, None);
    Ok(())
}

async fn listed(after: Option<&str>, limit: u32) -> Result<Vec<String>, String> {
    let page = redhaven_tenant_contract::list(after.map(Id::from), limit).await;
    page.map(|ids| ids.iter().map(ToString::to_string).collect())
        .map_err(|error| error.to_string())
}

#[laravel::test(app = in_one_database)]
async fn list_pages_through_the_ids_of_the_tenants_in_order(
    _app: Application,
) -> laravel::Result<()> {
    for id in ["initech", "acme", "globex"] {
        tenants::create().id(tenant_id(id)).await?;
    }

    assert_eq!(
        listed(None, 2).await,
        Ok(vec!["acme".into(), "globex".into()])
    );
    assert_eq!(listed(Some("globex"), 2).await, Ok(vec!["initech".into()]));
    assert_eq!(listed(Some("b"), 1).await, Ok(vec!["globex".into()]));
    assert_eq!(listed(Some("initech"), 2).await, Ok(vec![]));
    let in_a_tenant = run(tenant_id("acme"), || async { Ok(listed(None, 5).await) });
    assert_eq!(in_a_tenant.await?.map(|ids| ids.len()), Ok(3));
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn list_reads_the_central_database_in_a_tenant(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    let in_a_tenant = run(tenant_id("acme"), || async { Ok(listed(None, 5).await) });

    assert_eq!(in_a_tenant.await?, Ok(vec!["acme".to_owned()]));
    Ok(())
}

#[laravel::test(app = without_the_tenants_table)]
async fn list_gives_an_error_without_the_tenants_table(_app: Application) -> laravel::Result<()> {
    let error = listed(None, 5).await.unwrap_err();

    assert!(error.contains("no `tenants` table"), "{error}");
    Ok(())
}

/// A delete in flight holds the gate. A hold then gives `Later` at once, and a hold of work that
/// entered the tenant before its delete gives `Gone` after it, as does one of work that entered
/// the tenant that a create replaced.
#[laravel::test]
async fn hold_gives_yes_later_and_gone_at_each_level() -> laravel::Result<()> {
    at_each_level(
        [
            Deployment::new("hold_levels_df"),
            Deployment::new("hold_levels_rc"),
            Deployment::new("hold_levels_rr"),
            Deployment::new("hold_levels_si"),
        ],
        async |deployment, level| {
            acme_and_globex().await?;
            let (reach, _) = writer(Writes::TicketAndItem, None, None).await?;
            assert_eq!(reach, Reach::Yes, "{level:?}");

            let acme = tenant_id("acme");
            let entered_before = run(&acme, || async {
                if deployment.server.is_some() {
                    let work = other_work()?;
                    let item = hold_the_item_of_acme(&work).await?;
                    let deleting = at(deletes_the_items);
                    let during = async {
                        waits_at(&deleting).await?;
                        let written = writer(Writes::Nothing, None, None).await;
                        item.commit().await?;
                        written
                    };
                    let (deleted, written) = tokio::join!(tenants::delete(&acme), during);
                    work.close().await;
                    deleted?;
                    let (reach, waited) = written?;
                    assert_eq!(reach, Reach::Later, "{level:?}");
                    assert!(waited < AT_ONCE, "{waited:?} at {level:?}");
                } else {
                    tenants::delete(&acme).await?;
                }
                let (gone, _) = writer(Writes::Item, None, None).await?;
                tenants::create().id(&acme).await?;
                let (replaced, _) = writer(Writes::Item, None, None).await?;
                Ok((gone, replaced))
            });

            assert_eq!(
                entered_before.await?,
                (Reach::Gone, Reach::Gone),
                "{level:?}"
            );
            assert_eq!(writer(Writes::Item, None, None).await?.0, Reach::Yes);
            let items = central(|| {
                db::table("items")
                    .filter(col("tenant_id").eq("acme"))
                    .count()
            });
            assert_eq!(items.await?, 1, "{level:?}");
            Ok(())
        },
    )
    .await
}

/// The hold takes no lock that other work holds, or that a delete waits for. An open update of
/// the tenant's row doesn't make it wait, nor does a delete that waits for another writer's hold.
#[laravel::test]
async fn hold_never_waits_for_a_row_lock() -> laravel::Result<()> {
    at_each_level(
        [
            Deployment::new("hold_waits_df"),
            Deployment::new("hold_waits_rc"),
            Deployment::new("hold_waits_rr"),
            Deployment::new("hold_waits_si"),
        ],
        async |deployment, level| {
            if deployment.server.is_none() {
                return Ok(());
            }
            acme_and_globex().await?;
            let work = other_work()?;
            let mut update = work.begin().await?;
            let busy = "UPDATE tenants SET down = down WHERE id = 'acme'";
            central(|| update.query(busy).statement()).await?;
            let (reach, waited) = writer(Writes::Item, None, None).await?;
            update.rollback().await?;
            assert_eq!(reach, Reach::Yes, "{level:?}");
            assert!(waited < AT_ONCE, "{waited:?} at {level:?}");

            let (held, commit) = (Notify::new(), Notify::new());
            let locking = at(locks_the_gate);
            let delete = async {
                after(&held).await?;
                tenants::delete(tenant_id("acme")).await
            };
            let while_the_delete_waits = async {
                let written = match waits_at(&locking).await {
                    Ok(()) => writer(Writes::Nothing, None, None).await,
                    Err(error) => Err(error),
                };
                commit.notify_one();
                written
            };
            let first = writer(Writes::Item, Some(&held), Some(&commit));
            let (first, deleted, second) = tokio::join!(first, delete, while_the_delete_waits);
            work.close().await;

            assert_eq!(first?.0, Reach::Yes, "{level:?}");
            deleted?;
            let (reach, waited) = second?;
            assert_eq!(reach, Reach::Later, "{level:?}");
            assert!(waited < AT_ONCE, "{waited:?} at {level:?}");
            assert_eq!(rows_of_acme_and_globex().await?, [0, 6], "{level:?}");
            Ok(())
        },
    )
    .await
}

/// A tenant's row without a gate, which only a change by hand leaves, gives `Later`. When other
/// work holds that row, the hold doesn't wait for it, and reports nothing.
#[laravel::test]
async fn hold_doesnt_wait_for_a_locked_row_of_a_tenant_without_a_gate() -> laravel::Result<()> {
    at_each_level(
        [
            Deployment::new("hold_ungated_df"),
            Deployment::new("hold_ungated_rc"),
            Deployment::new("hold_ungated_rr"),
            Deployment::new("hold_ungated_si"),
        ],
        async |deployment, level| {
            if deployment.server.is_none() {
                return Ok(());
            }
            let by_hand = values! { id: "acme", data: &json!({}) };
            central(|| db::table("tenants").insert(by_hand)).await?;
            let work = other_work()?;
            let mut update = work.begin().await?;
            let busy = "UPDATE tenants SET down = down WHERE id = 'acme'";
            central(|| update.query(busy).statement()).await?;

            let (reach, waited) = writer(Writes::Item, None, None).await?;
            update.rollback().await?;
            work.close().await;

            assert_eq!(reach, Reach::Later, "{level:?}");
            assert!(waited < AT_ONCE, "{waited:?} at {level:?}");
            Ok(())
        },
    )
    .await
}

/// A writer holds last against a delete in each order. It commits before the delete locks the
/// gate, and the delete removes its rows. It holds while the delete holds the gate, gets `Later`,
/// and rolls back. Or the delete comes after the hold, waits for the writer's commit, and then
/// removes its rows. No row of `acme` stays, and the delete runs once, without a deadlock.
#[laravel::test]
async fn a_writer_that_holds_last_against_a_delete_in_each_order_leaves_no_row()
-> laravel::Result<()> {
    at_each_level(
        [
            Deployment::new("writer_orders_df"),
            Deployment::new("writer_orders_rc"),
            Deployment::new("writer_orders_rr"),
            Deployment::new("writer_orders_si"),
        ],
        async |deployment, level| {
            let acme = tenant_id("acme");
            acme_and_globex().await?;
            let runs = runs_of_the_delete();
            let (reach, _) = writer(Writes::TicketAndItem, None, None).await?;
            assert_eq!(reach, Reach::Yes);
            tenants::delete(&acme).await?;
            assert_eq!(
                rows_of_acme_and_globex().await?,
                [0, 6],
                "before, at {level:?}"
            );

            if deployment.server.is_some() {
                acme_and_acme_only().await?;
                let work = other_work()?;
                let item = hold_the_item_of_acme(&work).await?;
                let deleting = at(deletes_the_items);
                let during = async {
                    waits_at(&deleting).await?;
                    let written = writer(Writes::Reply, None, None).await;
                    item.commit().await?;
                    written
                };
                let (deleted, written) = tokio::join!(tenants::delete(&acme), during);
                work.close().await;
                deleted?;
                assert_eq!(written?.0, Reach::Later, "{level:?}");
                assert_eq!(
                    rows_of_acme_and_globex().await?,
                    [0, 6],
                    "during, at {level:?}"
                );
            }

            acme_and_acme_only().await?;
            let (held, commit) = (Notify::new(), Notify::new());
            let locking = at(waits_for_the_writer);
            let delete = async {
                after(&held).await?;
                tenants::delete(&acme).await
            };
            let finished = AtomicBool::new(false);
            let delete = async {
                let deleted = delete.await;
                finished.store(true, Ordering::SeqCst);
                deleted
            };
            let then_commit = async {
                let waited = if deployment.server.is_some() {
                    waits_at(&locking).await
                } else {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    Ok(())
                };
                let waited_for_the_writer = !finished.load(Ordering::SeqCst);
                commit.notify_one();
                waited?;
                assert!(waited_for_the_writer, "the delete didn't wait");
                Ok::<(), laravel::Error>(())
            };
            let writes = writer(Writes::TicketAndItem, Some(&held), Some(&commit));
            let (written, deleted, released) = tokio::join!(writes, delete, then_commit);
            released?;
            assert_eq!(written?.0, Reach::Yes, "{level:?}");
            deleted?;
            assert_eq!(
                rows_of_acme_and_globex().await?,
                [0, 6],
                "after, at {level:?}"
            );
            let runs = runs.load(Ordering::SeqCst);
            if deployment.server.is_some() {
                assert_eq!(runs, 3, "each delete runs once, at {level:?}");
            } else {
                assert!(runs >= 2, "{runs} runs");
            }
            Ok(())
        },
    )
    .await
}

/// `acme` again, with the rows of `acme_and_globex`.
async fn acme_and_acme_only() -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    run(tenant_id("acme"), || async {
        common::write_ticket().await?;
        let item = values! { tenant_id: "acme", body: "acme" };
        db::table("items").insert(item).await?;
        Ok(())
    })
    .await?;
    let order = values! { tenant_id: "acme", total: 1 };
    central(|| db::table("orders").insert(order))
        .await
        .map(drop)
}

/// A writer locks the tenant's order first, as a package does with a table that it marks as
/// locked first. The delete deletes the orders right after it locks the gate, so it waits for the
/// writer there, and holds nothing else of the tenant. The writer's ticket, whose foreign key
/// reads the tenant's row, doesn't wait for the delete, and its hold gives `Later`. Were the
/// orders deleted after the row's lock, the two would deadlock.
#[laravel::test]
async fn a_writer_that_locks_a_marked_row_first_against_a_delete_never_deadlocks()
-> laravel::Result<()> {
    at_each_level(
        [
            Deployment::new("marked_first_df"),
            Deployment::new("marked_first_rc"),
            Deployment::new("marked_first_rr"),
            Deployment::new("marked_first_si"),
        ],
        async |deployment, level| {
            if deployment.server.is_none() {
                return Ok(());
            }
            acme_and_globex().await?;
            let runs = runs_of_the_delete();
            let (locked, deleting) = (Notify::new(), at(deletes_the_orders));
            let writes = run(tenant_id("acme"), || async {
                let mut transaction = db::begin().await?;
                let written = transaction
                    .scope(async |_| {
                        let order = "SELECT id FROM orders WHERE tenant_id = 'acme' FOR UPDATE";
                        db::default_connection()?.query(order).select().await?;
                        locked.notify_one();
                        waits_at(&deleting).await?;
                        create!(Ticket { subject: "late" }).await?;
                        let started = Instant::now();
                        let reach = hold().await.map_err(failed)?;
                        Ok((reach, started.elapsed()))
                    })
                    .await;
                transaction.rollback().await?;
                written
            });
            let delete = async {
                after(&locked).await?;
                tenants::delete(tenant_id("acme")).await
            };

            let (written, deleted) = tokio::join!(writes, delete);

            let (reach, waited) = written?;
            assert_eq!(reach, Reach::Later, "{level:?}");
            assert!(waited < AT_ONCE, "{waited:?} at {level:?}");
            deleted?;
            assert_eq!(runs.load(Ordering::SeqCst), 1, "{level:?}");
            assert_eq!(rows_of_acme_and_globex().await?, [0, 6], "{level:?}");
            Ok(())
        },
    )
    .await
}

/// A writer inside a transaction of the application holds in a savepoint. A delete comes while
/// the transaction holds the tenant's row through a ticket's foreign key. On PostgreSQL it locks
/// the gate and waits for the row, so the writer's hold gives `Later`, and its savepoint rolls
/// back. On MySQL and MariaDB it waits for the row before the gate, so the hold gives `Yes`. Either
/// way, the delete removes what the application commits. A delete that comes after a hold that gave
/// `Yes` waits for the application's commit, and removes the item too.
#[laravel::test]
async fn a_joined_writer_against_a_delete_leaves_no_row() -> laravel::Result<()> {
    at_each_level(
        [
            Deployment::new("joined_writer_df"),
            Deployment::new("joined_writer_rc"),
            Deployment::new("joined_writer_rr"),
            Deployment::new("joined_writer_si"),
        ],
        async |deployment, level| {
            acme_and_globex().await?;
            let runs = runs_of_the_delete();
            if deployment.server.is_some() {
                let (wrote, locking) = (Notify::new(), at(waits_for_the_tickets_key));
                let ready = async {
                    wrote.notify_one();
                    waits_at(&locking).await
                };
                let delete = async {
                    after(&wrote).await?;
                    tenants::delete(tenant_id("acme")).await
                };
                let (written, deleted) = tokio::join!(joined_writer(ready, None, None), delete);
                let (reach, waited) = written?;
                let first_waits_at_the_gate = engine(deployment) == Some("postgres");
                let expected = if first_waits_at_the_gate {
                    Reach::Later
                } else {
                    Reach::Yes
                };
                assert_eq!(reach, expected, "{level:?}");
                assert!(waited < AT_ONCE, "{waited:?} at {level:?}");
                deleted?;
                assert_eq!(
                    rows_of_acme_and_globex().await?,
                    [0, 6],
                    "during, at {level:?}"
                );
                acme_and_acme_only().await?;
            }

            let (held, commit, locking) = (Notify::new(), Notify::new(), at(waits_for_the_writer));
            let delete = async {
                after(&held).await?;
                tenants::delete(tenant_id("acme")).await
            };
            let then_commit = async {
                let waited = if deployment.server.is_some() {
                    waits_at(&locking).await
                } else {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    Ok(())
                };
                commit.notify_one();
                waited
            };
            let writes = joined_writer(async { Ok(()) }, Some(&held), Some(&commit));
            let (written, deleted, released) = tokio::join!(writes, delete, then_commit);
            released?;
            assert_eq!(written?.0, Reach::Yes, "{level:?}");
            deleted?;
            assert_eq!(
                rows_of_acme_and_globex().await?,
                [0, 6],
                "after, at {level:?}"
            );
            let runs = runs.load(Ordering::SeqCst);
            if deployment.server.is_some() {
                assert_eq!(runs, 2, "each delete runs once, at {level:?}");
            } else {
                assert!(runs >= 1, "{runs} runs");
            }
            Ok(())
        },
    )
    .await
}

/// On PostgreSQL, a delete inside a transaction at REPEATABLE READ refuses before it changes
/// anything: the tenant stays up, with each of its rows, even when the transaction commits. At
/// READ COMMITTED it deletes the tenant. MySQL, MariaDB, and SQLite delete at any level, because
/// each statement of the delete reads the latest rows.
#[laravel::test]
async fn a_joined_delete_at_repeatable_read_returns_delete_needs_read_committed_on_postgres()
-> laravel::Result<()> {
    at_each_level(
        [
            Deployment::new("joined_delete_df"),
            Deployment::new("joined_delete_rc"),
            Deployment::new("joined_delete_rr"),
            Deployment::new("joined_delete_si"),
        ],
        async |deployment, level| {
            acme_and_globex().await?;
            let postgres = engine(deployment) == Some("postgres");

            let deleted =
                central(|| db::transaction(async |_| Ok(tenants::delete(tenant_id("acme")).await)));
            let deleted = deleted.await?;

            let refused = postgres && level != Level::ReadCommitted;
            if !refused {
                deleted?;
                assert_eq!(rows_of_acme_and_globex().await?, [0, 6], "{level:?}");
                return Ok(());
            }
            let error = deleted.unwrap_err();
            match error.downcast_ref() {
                Some(Error::DeleteNeedsReadCommitted { id, level }) => {
                    assert_eq!((id.as_str(), level.as_str()), ("acme", "REPEATABLE READ"));
                }
                _ => panic!("{error:#}"),
            }
            let acme = tenants::find(tenant_id("acme")).await?.expect("acme stays");
            assert!(!acme.down);
            assert_eq!(rows_of_acme_and_globex().await?, [6, 6]);
            Ok(())
        },
    )
    .await
}

/// Writers inside transactions of the application keep their share of the gate until they
/// commit, and new ones start all the time. On PostgreSQL, a waiting `FOR UPDATE` lets new shares
/// in ahead of it. The delete's advisory lock makes each new hold give `Later` while the delete
/// waits, as MySQL and MariaDB do for a share behind a waiting lock. So the delete commits after each
/// writer that held before its first lock, and before each writer that holds after that. A writer
/// that enters `acme` after the delete gets no generation, and stops.
#[laravel::test]
async fn a_delete_waits_at_most_for_the_longest_joined_writer_in_flight() -> laravel::Result<()> {
    let deployment = Deployment::new("starving");
    let test = async |_| {
        if deployment.server.is_none() {
            return Ok(());
        }
        acme_and_globex().await?;
        let locked = Arc::new(Mutex::new(None));
        db::manager().before_executing({
            let locked = Arc::clone(&locked);
            move |query| {
                if locks_the_gate(&query.sql.to_ascii_lowercase()) {
                    locked.lock().unwrap().get_or_insert_with(Instant::now);
                }
                Ok(())
            }
        });
        let held = Mutex::new(Vec::new());
        let until = Instant::now() + Duration::from_secs(8);
        let writer = async |starts: u64| {
            tokio::time::sleep(Duration::from_millis(50 * starts)).await;
            while Instant::now() < until {
                let write = run(tenant_id("acme"), || async {
                    if key("x") == "tenant:acme:x" {
                        return Ok(Reach::Gone);
                    }
                    let mut transaction = db::begin().await?;
                    let started = Instant::now();
                    let reach = transaction
                        .scope(async |_| hold().await.map_err(failed))
                        .await;
                    if reach.as_ref().is_ok_and(|reach| *reach == Reach::Yes) {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        transaction.commit().await?;
                        held.lock().unwrap().push((started, Instant::now()));
                    } else {
                        transaction.rollback().await?;
                    }
                    reach
                });
                match write.await? {
                    Reach::Gone => break,
                    Reach::Later => tokio::time::sleep(Duration::from_millis(10)).await,
                    _ => {}
                }
            }
            Ok::<(), laravel::Error>(())
        };
        let delete = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            tenants::delete(tenant_id("acme")).await?;
            Ok::<_, laravel::Error>(Instant::now())
        };

        let (one, two, three, four, deleted) =
            tokio::join!(writer(0), writer(1), writer(2), writer(3), delete);

        one?;
        two?;
        three?;
        four?;
        let deleted = deleted?;
        let locked = locked.lock().unwrap().expect("the delete locked the gate");
        let held = held.lock().unwrap().clone();
        let in_flight = held.iter().filter(|(started, _)| *started < locked);
        let in_flight: Vec<_> = in_flight
            .filter(|(_, committed)| *committed > locked)
            .collect();
        assert!(
            !in_flight.is_empty(),
            "no writer was in flight when the delete came"
        );
        for (_, committed) in &in_flight {
            assert!(
                *committed < deleted,
                "the delete committed before a writer in flight"
            );
        }
        let a_while_after = locked + Duration::from_millis(50);
        let after: Vec<_> = held
            .iter()
            .filter(|(started, _)| *started > a_while_after && *started < deleted)
            .collect();
        assert!(
            after.is_empty(),
            "{} writers held after the delete came",
            after.len()
        );
        assert_eq!(rows_of_acme_and_globex().await?, [0, 6]);
        Ok(())
    };

    deployment.run(deployed(&deployment), test).await
}

/// A transaction whose snapshot is older than the delete of its tenant holds after the delete.
/// PostgreSQL at REPEATABLE READ fails the hold with a serialization failure, 40001, and MariaDB
/// with snapshot isolation fails it with error 1020. The hold gives the server's error. At READ
/// COMMITTED, and on MySQL, it reads the latest rows, and gives `Gone`.
#[laravel::test]
async fn hold_gives_the_servers_error_for_a_snapshot_older_than_the_delete() -> laravel::Result<()>
{
    at_each_level(
        [
            Deployment::new("old_snapshot_df"),
            Deployment::new("old_snapshot_rc"),
            Deployment::new("old_snapshot_rr"),
            Deployment::new("old_snapshot_si"),
        ],
        async |deployment, level| {
            if deployment.server.is_none() {
                return Ok(());
            }
            acme_and_globex().await?;
            let (read, deleted) = (Notify::new(), Notify::new());
            let writes = run(tenant_id("acme"), || async {
                let mut transaction = db::begin().await?;
                let held = transaction
                    .scope(async |_| {
                        let snapshot = "SELECT COUNT(*) FROM tenant_gates";
                        db::default_connection()?
                            .query(snapshot)
                            .scalar::<i64>()
                            .await?;
                        read.notify_one();
                        after(&deleted).await?;
                        Ok(hold().await)
                    })
                    .await;
                transaction.rollback().await?;
                held
            });
            let delete = async {
                after(&read).await?;
                let done = tenants::delete(tenant_id("acme")).await;
                deleted.notify_one();
                done
            };

            let (held, done) = tokio::join!(writes, delete);
            done?;

            let held = held?;
            match (engine(deployment), level) {
                (Some("postgres"), Level::RepeatableRead) => {
                    let error = held.unwrap_err();
                    assert!(error.contains("could not serialize"), "{error}");
                }
                (Some("mariadb"), Level::Snapshot) => {
                    let error = held.unwrap_err();
                    assert!(error.contains("Record has changed"), "{error}");
                }
                _ => assert_eq!(held, Ok(Reach::Gone), "{level:?}"),
            }
            Ok(())
        },
    )
    .await
}

/// An application on SQLite files whose connection waits for another write 1 second at most.
fn deployed_with_a_short_busy_timeout(deployment: &Deployment) -> Application {
    let central = deployment.url(&deployment.central());
    let short = central.replace("busy_timeout=60000", "busy_timeout=1000");
    assert_ne!(short, central);
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .tenant_model::<Ticket>()
        .tenant_table("replies")
        .tenant_table("items");
    deployment
        .configure()
        .with_migrations(ticket_migrations())
        .with_migrations(gate_migrations())
        .with_config(move |config, _| {
            let short = ConnectionConfig::new(short.clone());
            config.database.add_connection("app", short);
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create()
}

/// `count` errors that SQLite gives a write while another connection holds the write lock:
/// `SQLITE_BUSY`, past a `busy_timeout` of 0.
async fn busy_errors(
    deployment: &Deployment,
    count: usize,
) -> laravel::Result<Vec<laravel::Error>> {
    let central = deployment.url(&deployment.central());
    let holder = db::manager().connect(ConnectionConfig::new(central.clone()))?;
    let mut held = holder.begin().await?;
    held.query("UPDATE tenants SET down = down")
        .statement()
        .await?;
    let at_once = central.replace("busy_timeout=60000", "busy_timeout=0");
    let other = db::manager().connect(ConnectionConfig::new(at_once))?;
    let mut errors = Vec::new();
    for _ in 0..count {
        let refused = other
            .query("UPDATE tenants SET down = down")
            .statement()
            .await;
        errors.push(refused.expect_err("the write lock is held"));
    }
    held.rollback().await?;
    holder.close().await;
    other.close().await;

    Ok(errors)
}

/// Gives the next statements that `at` picks the errors of `errors`, one each, and counts the
/// statements that it picks. A transaction's start is the statement `begin`.
struct Injected {
    errors: Mutex<Vec<laravel::Error>>,
    picked: AtomicUsize,
}

impl Injected {
    fn install(at: fn(&str) -> bool) -> Arc<Self> {
        let injected = Arc::new(Self {
            errors: Mutex::new(Vec::new()),
            picked: AtomicUsize::new(0),
        });
        db::manager().before_executing({
            let injected = Arc::clone(&injected);
            move |query| injected.check(at, &query.sql.to_ascii_lowercase())
        });
        db::manager().before_starting_transaction({
            let injected = Arc::clone(&injected);
            move |_, _| injected.check(at, "begin")
        });

        injected
    }

    fn check(&self, at: fn(&str) -> bool, sql: &str) -> laravel::Result<()> {
        if !at(sql) {
            return Ok(());
        }
        self.picked.fetch_add(1, Ordering::SeqCst);
        self.errors.lock().unwrap().pop().map_or(Ok(()), Err)
    }

    /// Runs `work` with `errors` to give, and returns what it returns, and how many statements
    /// `at` picked.
    async fn during<T>(
        &self,
        errors: Vec<laravel::Error>,
        work: impl IntoFuture<Output = T>,
    ) -> (T, usize) {
        *self.errors.lock().unwrap() = errors;
        self.picked.store(0, Ordering::SeqCst);
        let done = work.await;
        self.errors.lock().unwrap().clear();

        (done, self.picked.load(Ordering::SeqCst))
    }
}

fn takes_the_tenant_down(sql: &str) -> bool {
    sql.starts_with("update") && sql.contains("tenants") && sql.contains("down")
}

fn begins(sql: &str) -> bool {
    sql == "begin"
}

/// SQLite takes one write at a time, and a statement waits for a transaction that writes as long
/// as `busy_timeout`. A delete takes the tenant down first, in a statement of its own. Past the
/// timeout, that statement fails with `SQLITE_BUSY`, and runs again.
#[laravel::test]
async fn a_take_down_during_a_transaction_that_holds_the_write_lock_past_the_busy_timeout_runs_again()
-> laravel::Result<()> {
    let deployment = Deployment::new("busy_down");
    if deployment.server.is_some() {
        return Ok(());
    }
    let test = async |_| {
        acme_and_globex().await?;
        let downs = Injected::install(takes_the_tenant_down);
        let (held, commit) = (Notify::new(), Notify::new());
        let delete_then_commit = async {
            after(&held).await?;
            let then_commit = async {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                commit.notify_one();
            };
            let deleted = downs.during(Vec::new(), tenants::delete(tenant_id("acme")));
            Ok::<_, laravel::Error>(tokio::join!(deleted, then_commit).0)
        };
        let writes = writer(Writes::TicketAndItem, Some(&held), Some(&commit));

        let (written, deleted) = tokio::join!(writes, delete_then_commit);
        let (deleted, runs) = deleted?;

        assert_eq!(written?.0, Reach::Yes);
        deleted?;
        assert_eq!(runs, 2);
        assert_eq!(rows_of_acme_and_globex().await?, [0, 6]);
        Ok(())
    };

    deployment
        .run(deployed_with_a_short_busy_timeout(&deployment), test)
        .await
}

/// Another connection takes the write lock after the delete took the tenant down, and holds it
/// past `busy_timeout` when the delete's transaction starts. The transaction fails with
/// `SQLITE_BUSY`, and the delete runs it again.
#[laravel::test]
async fn a_delete_during_a_transaction_that_holds_the_write_lock_past_the_busy_timeout_runs_again()
-> laravel::Result<()> {
    let deployment = Deployment::new("busy_remove");
    if deployment.server.is_some() {
        return Ok(());
    }
    let test = async |_| {
        acme_and_globex().await?;
        let busy = busy_errors(&deployment, 1).await?;
        let starts = Injected::install(begins);

        let (deleted, runs) = starts
            .during(busy, tenants::delete(tenant_id("acme")))
            .await;

        deleted?;
        assert_eq!(runs, 2);
        assert_eq!(rows_of_acme_and_globex().await?, [0, 6]);
        Ok(())
    };

    deployment
        .run(deployed_with_a_short_busy_timeout(&deployment), test)
        .await
}

/// A delete whose transaction fails with an error that no second run can cure, such as one that
/// isn't the server's, runs it once, and returns that error. The tenant stays, down, with each of
/// its rows.
#[laravel::test]
async fn a_delete_whose_error_no_second_run_can_cure_runs_once() -> laravel::Result<()> {
    let deployment = Deployment::new("uncured");
    let test = async |_| {
        acme_and_globex().await?;
        let away = (0..3).map(|_| laravel::Error::msg("the disk of the server is full"));
        let starts = Injected::install(begins);

        let (deleted, runs) = starts
            .during(away.collect(), tenants::delete(tenant_id("acme")))
            .await;

        let error = deleted.unwrap_err();
        assert!(
            format!("{error:#}").contains("the disk of the server is full"),
            "{error:#}"
        );
        assert_eq!(runs, 1);
        let acme = tenants::find(tenant_id("acme")).await?.expect("acme stays");
        assert!(acme.down);
        assert_eq!(rows_of_acme_and_globex().await?, [6, 6]);
        Ok(())
    };

    deployment.run(deployed(&deployment), test).await
}

/// A take down that SQLite finds busy each time runs three times in all, and the delete returns
/// the busy error. The tenant stays, with each of its rows.
#[laravel::test]
async fn a_take_down_that_stays_busy_runs_three_times() -> laravel::Result<()> {
    let deployment = Deployment::new("busy_thrice");
    if deployment.server.is_some() {
        return Ok(());
    }
    let test = async |_| {
        acme_and_globex().await?;
        let busy = busy_errors(&deployment, 3).await?;
        let downs = Injected::install(takes_the_tenant_down);

        let (deleted, runs) = downs.during(busy, tenants::delete(tenant_id("acme"))).await;

        let error = deleted.unwrap_err();
        assert!(format!("{error:#}").contains("locked"), "{error:#}");
        assert_eq!(runs, 3);
        assert_eq!(rows_of_acme_and_globex().await?, [6, 6]);
        Ok(())
    };

    deployment
        .run(deployed_with_a_short_busy_timeout(&deployment), test)
        .await
}

/// A take down that fails for another cause than a busy database runs once.
#[laravel::test]
async fn a_take_down_that_fails_for_another_cause_runs_once() -> laravel::Result<()> {
    let deployment = Deployment::new("down_fails");
    if deployment.server.is_some() {
        return Ok(());
    }
    let test = async |_| {
        acme_and_globex().await?;
        let downs = Injected::install(takes_the_tenant_down);
        let away = vec![laravel::Error::msg("the database is away")];

        let (deleted, runs) = downs.during(away, tenants::delete(tenant_id("acme"))).await;

        let error = deleted.unwrap_err();
        assert!(format!("{error:#}").contains("away"), "{error:#}");
        assert_eq!(runs, 1);
        Ok(())
    };

    deployment
        .run(deployed_with_a_short_busy_timeout(&deployment), test)
        .await
}

/// `in_one_database`, whose provider names `orders` too, as an application does that names a table
/// of a package.
fn naming_the_orders() -> Application {
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .tenant_model::<Ticket>()
        .tenant_table("replies")
        .tenant_table("orders");
    common::configure()
        .with_migrations(ticket_migrations())
        .with_migrations(gate_migrations())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// Each statement of a delete of `acme` that locks or deletes a row: `gate`, `row`, or the
/// table that it deletes from.
async fn steps_of_a_delete() -> laravel::Result<Vec<String>> {
    tenants::create().id(tenant_id("acme")).await?;
    let order = values! { tenant_id: "acme", total: 1 };
    central(|| db::table("orders").insert(order)).await?;
    let statements = statements();

    tenants::delete(tenant_id("acme")).await?;

    let statements = statements.lock().unwrap().clone();
    let steps = statements.iter().filter_map(|sql| {
        let sql = sql.to_ascii_lowercase();
        let mut words = sql.split_whitespace();
        words.find(|word| *word == "from")?;
        let table = words.next()?.trim_matches(['"', '`']).to_owned();
        if sql.starts_with("delete") {
            return Some(table);
        }
        let gate = table == "tenant_gates" && sql.contains("generation");
        let row = table == "tenants" && !sql.contains("join");
        match (sql.starts_with("select"), gate, row) {
            (true, true, _) => Some("gate".to_owned()),
            (true, _, true) => Some("row".to_owned()),
            _ => None,
        }
    });
    Ok(steps.collect())
}

const THE_MARKED_TABLES_RIGHT_AFTER_THE_GATE: [&str; 9] = [
    "gate",
    "orders",
    "row",
    "replies",
    "tickets",
    "domains",
    "tenant_impersonations",
    "tenant_gates",
    "tenants",
];

/// The delete locks the gate, deletes the rows of each table marked as locked first, and only
/// then locks the tenant's row and deletes the rest.
#[laravel::test(app = in_one_database)]
async fn a_delete_deletes_the_marked_tables_right_after_it_locks_the_gate(
    _app: Application,
) -> laravel::Result<()> {
    assert_eq!(
        steps_of_a_delete().await?,
        THE_MARKED_TABLES_RIGHT_AFTER_THE_GATE
    );
    Ok(())
}

/// A package's table that the application names too keeps its mark, read by its name, and its
/// place in the delete.
#[laravel::test(app = naming_the_orders)]
async fn an_application_that_names_a_marked_table_doesnt_lose_the_mark(
    _app: Application,
) -> laravel::Result<()> {
    assert_eq!(
        steps_of_a_delete().await?,
        THE_MARKED_TABLES_RIGHT_AFTER_THE_GATE
    );
    Ok(())
}

/// An application whose tenants have databases of their own, on the databases of `deployment`.
fn deployed_with_databases(deployment: &Deployment) -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(tenant_migrations());
    deployment
        .configure()
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create()
}

/// The URL of the database of tenant `id`.
fn database_of(deployment: &Deployment, id: &str) -> String {
    deployment.url(&format!("{}{id}", deployment.prefix()))
}

/// How many sessions the server has on the database of tenant `id`. A SQLite file has none to
/// count.
async fn sessions(deployment: &Deployment, id: &str) -> laravel::Result<Option<i64>> {
    let Some(url) = &deployment.server else {
        return Ok(None);
    };
    let server = db::manager().connect(ConnectionConfig::new(url.clone()))?;
    let database = format!("{}{id}", deployment.prefix());
    let sessions = if server.driver() == Driver::Postgres {
        db::query!(
            &server,
            "SELECT count(*) FROM pg_stat_activity WHERE datname = {database}"
        )
    } else {
        db::query!(
            &server,
            "SELECT count(*) FROM information_schema.processlist WHERE db = {database}"
        )
    };
    let sessions = sessions.scalar::<i64>().await;
    server.close().await;

    sessions
}

/// A session of another process on the database of a tenant outlives the delete of the tenant.
/// When a create of the same ID makes the database again, that session reaches the new one. Work
/// that entered the old tenant holds in its transaction there, gets `Gone`, and rolls back, so
/// nothing of the old tenant commits into the new one. Work that entered the new tenant gets
/// `Yes` on the same session.
#[laravel::test]
async fn a_session_of_a_deleted_tenants_database_cant_commit_into_the_new_one()
-> laravel::Result<()> {
    let deployment = Deployment::new("stale");
    let test = async |_| {
        let acme = tenant_id("acme");
        tenants::create().id(&acme).await?;
        let mut other_process = ConnectionConfig::new(database_of(&deployment, "acme"));
        other_process.max_connections = 1;
        db::manager().add_connection("other_process", other_process);
        let on_the_session = async || {
            let write = async {
                let session = db::manager().connection("other_process")?;
                let mut transaction = session.begin().await?;
                let held = transaction
                    .scope(async |_| {
                        let note = values! { body: "stale" };
                        db::table("notes").insert(note).await?;
                        Ok(hold().await)
                    })
                    .await;
                transaction.rollback().await?;
                held
            };
            db::using_connection("other_process", write).await
        };
        let (entered, recreated) = (Notify::new(), Notify::new());
        let old_work = run(&acme, || async {
            let session = db::manager().connection("other_process")?;
            session
                .query("SELECT COUNT(*) FROM notes")
                .scalar::<i64>()
                .await?;
            entered.notify_one();
            after(&recreated).await?;
            on_the_session().await
        });
        let delete_and_create = async {
            after(&entered).await?;
            tenants::delete(&acme).await?;
            tenants::create().id(&acme).await?;
            recreated.notify_one();
            Ok::<(), laravel::Error>(())
        };

        let (old, recreate) = tokio::join!(old_work, delete_and_create);
        recreate?;

        assert_eq!(old?, Ok(Reach::Gone));
        assert_eq!(run(&acme, on_the_session).await?, Ok(Reach::Yes));
        let notes = run(&acme, || Note::query().count());
        assert_eq!(notes.await?, 0);
        db::manager().connection("other_process")?.close().await;
        Ok(())
    };

    deployment
        .run(deployed_with_databases(&deployment), test)
        .await
}

/// `delete` closes the connections of this process to the tenant's database before it returns.
/// On MySQL and MariaDB a drop leaves each open session, so an open connection of the pool would
/// reach the database that a create of the same ID makes again.
#[laravel::test]
async fn a_delete_closes_the_connections_of_this_process_to_the_tenants_database()
-> laravel::Result<()> {
    let deployment = Deployment::new("closed");
    let test = async |_| {
        let acme = tenant_id("acme");
        tenants::create().id(&acme).await?;
        run(&acme, || create!(Note { body: "one" })).await?;
        let Some(open) = sessions(&deployment, "acme").await? else {
            return Ok(());
        };
        assert!(open > 0, "the test opened no connection");

        tenants::delete(&acme).await?;

        assert_eq!(sessions(&deployment, "acme").await?, Some(0));
        Ok(())
    };

    deployment
        .run(deployed_with_databases(&deployment), test)
        .await
}

/// A process that has not yet reached a tenant's database has no connection to it. `run` opens
/// one.
#[laravel::test]
async fn run_opens_the_connection_to_the_database_of_the_tenant() -> laravel::Result<()> {
    let deployment = Deployment::new("opened");
    let test = async |_| {
        let acme = tenant_id("acme");
        tenants::create().id(&acme).await?;
        run(&acme, || create!(Note { body: "one" })).await?;
        let connection = db::manager().connection("tenant_acme")?;
        db::manager().remove_connection("tenant_acme");
        connection.close().await;
        let notes = Arc::new(Mutex::new(None));
        let work: Work = Box::pin({
            let notes = Arc::clone(&notes);
            async move {
                *notes.lock().unwrap() = Some(Note::query().count().await.unwrap());
            }
        });

        let reached = redhaven_tenant_contract::run(in_tenant("acme"), work).await;

        assert_eq!(reached.unwrap(), Reach::Yes);
        assert_eq!(*notes.lock().unwrap(), Some(1));
        Ok(())
    };

    deployment
        .run(deployed_with_databases(&deployment), test)
        .await
}

fn updates_the_orders(sql: &str) -> bool {
    sql.starts_with("update") && sql.contains("orders")
}

/// A writer that updates the tenant's order waits for the order's lock while a delete holds it,
/// right after its gate. When the delete commits, the update finds no row, so the writer wrote
/// nothing, and has nothing to hold. PostgreSQL at REPEATABLE READ, and MariaDB with snapshot
/// isolation, can fail the update instead. No row of `acme` stays.
#[laravel::test]
async fn a_writer_that_waits_for_a_marked_row_that_a_delete_deletes_updates_nothing()
-> laravel::Result<()> {
    at_each_level(
        [
            Deployment::new("marked_wait_df"),
            Deployment::new("marked_wait_rc"),
            Deployment::new("marked_wait_rr"),
            Deployment::new("marked_wait_si"),
        ],
        async |deployment, level| {
            if deployment.server.is_none() {
                return Ok(());
            }
            acme_and_globex().await?;
            let work = other_work()?;
            let item = hold_the_item_of_acme(&work).await?;
            let (deleting, updating) = (at(deletes_the_items), at(updates_the_orders));
            let update = async {
                waits_at(&deleting).await?;
                run(tenant_id("acme"), || async {
                    let mut transaction = db::begin().await?;
                    let updated = transaction
                        .scope(async |_| {
                            let sql =
                                "UPDATE orders SET total = total + 1 WHERE tenant_id = 'acme'";
                            db::default_connection()?.query(sql).statement().await
                        })
                        .await;
                    transaction.rollback().await?;
                    Ok::<_, laravel::Error>(updated)
                })
                .await
            };
            let release = async {
                let waited = waits_at(&updating).await;
                item.commit().await?;
                waited
            };

            let (deleted, updated, released) =
                tokio::join!(tenants::delete(tenant_id("acme")), update, release);
            work.close().await;

            released?;
            deleted?;
            match updated? {
                Ok(updated) => assert_eq!(updated.rows_affected(), 0, "{level:?}"),
                Err(error) => {
                    let server = error
                        .downcast_ref::<db::DatabaseError>()
                        .and_then(db::DatabaseError::as_server_error);
                    let serialization = server.is_some_and(|server| {
                        server.kind == db::ErrorKind::SerializationFailure
                            || server.mysql_errno == Some(1020)
                    });
                    let snapshot = matches!(
                        (engine(deployment), level),
                        (Some("postgres"), Level::RepeatableRead)
                            | (Some("mariadb"), Level::Snapshot)
                    );
                    assert!(serialization && snapshot, "{error:#} at {level:?}");
                }
            }
            assert_eq!(rows_of_acme_and_globex().await?, [0, 6], "{level:?}");
            Ok(())
        },
    )
    .await
}

/// A hold while a delete holds the gate gives `Later`, and reports nothing: the tenant's gate is
/// there, so the hold doesn't take the tenant for one without a gate.
#[laravel::test]
async fn a_hold_while_a_delete_holds_the_gate_reports_nothing() -> laravel::Result<()> {
    at_each_level(
        [
            Deployment::new("quiet_df"),
            Deployment::new("quiet_rc"),
            Deployment::new("quiet_rr"),
            Deployment::new("quiet_si"),
        ],
        async |deployment, level| {
            if deployment.server.is_none() {
                return Ok(());
            }
            let initech = tenant_id("initech");
            tenants::create().id(&initech).await?;
            let item = values! { tenant_id: "initech", body: "initech" };
            central(|| db::table("items").insert(item)).await?;
            let work = other_work()?;
            let mut held = work.begin().await?;
            let item = "SELECT id FROM items WHERE tenant_id = 'initech' FOR UPDATE";
            central(|| held.query(item).select()).await?;
            let deleting = at(deletes_the_items);
            let during = async {
                let waited = waits_at(&deleting).await;
                let reach = match waited {
                    Ok(()) => {
                        let hold_last = || async {
                            let mut transaction = db::begin().await?;
                            let reach = transaction.scope(async |_| Ok(hold().await)).await;
                            transaction.rollback().await?;
                            reach
                        };
                        run(&initech, hold_last).await
                    }
                    Err(error) => Err(error),
                };
                held.commit().await?;
                reach
            };

            let (deleted, reach) = tokio::join!(tenants::delete(&initech), during);
            work.close().await;

            deleted?;
            assert_eq!(reach?, Ok(Reach::Later), "{level:?}");
            let reported = REPORTED.lock().unwrap().clone();
            let of_initech: Vec<_> = reported
                .iter()
                .filter(|e| e.contains("`initech`"))
                .collect();
            assert!(of_initech.is_empty(), "{of_initech:?} at {level:?}");
            Ok(())
        },
    )
    .await
}

/// A delete inside a transaction of the application, against a writer that locks the tenant's
/// order first, and then writes a ticket, whose foreign key reads the tenant's row. The delete
/// takes the tenant down in its transaction only after the marked tables, so the writer's ticket
/// doesn't wait for it, and the two never wait for each other in turn. The writer's hold gives
/// `Later`, and the delete removes each row of the tenant.
#[laravel::test]
async fn a_joined_delete_against_a_writer_that_locks_a_marked_row_first_never_deadlocks()
-> laravel::Result<()> {
    at_each_level(
        [
            Deployment::new("joined_marked_df"),
            Deployment::new("joined_marked_rc"),
            Deployment::new("joined_marked_rr"),
            Deployment::new("joined_marked_si"),
        ],
        async |deployment, level| {
            let refused = engine(deployment) == Some("postgres") && level != Level::ReadCommitted;
            if deployment.server.is_none() || refused {
                return Ok(());
            }
            acme_and_globex().await?;
            let (locked, deleting) = (Notify::new(), at(deletes_the_orders));
            let writes = run(tenant_id("acme"), || async {
                let mut transaction = db::begin().await?;
                let written = transaction
                    .scope(async |_| {
                        let order = "SELECT id FROM orders WHERE tenant_id = 'acme' FOR UPDATE";
                        db::default_connection()?.query(order).select().await?;
                        locked.notify_one();
                        waits_at(&deleting).await?;
                        create!(Ticket { subject: "late" }).await?;
                        hold().await.map_err(failed)
                    })
                    .await;
                transaction.rollback().await?;
                written
            });
            let delete = async {
                after(&locked).await?;
                let joined = db::transaction(async |_| tenants::delete(tenant_id("acme")).await);
                Box::pin(central(|| joined)).await
            };

            let (written, deleted) = tokio::join!(writes, delete);

            assert_eq!(written?, Reach::Later, "{level:?}");
            deleted?;
            assert_eq!(rows_of_acme_and_globex().await?, [0, 6], "{level:?}");
            Ok(())
        },
    )
    .await
}

/// A tenant of the release before without a generation gets one from `migrate`, in its row and its
/// gate. So work that entered it before its delete gets `Gone` from a hold after it, and writes
/// nothing of the deleted tenant.
#[laravel::test]
async fn work_of_a_tenant_that_migrate_gave_a_generation_writes_nothing_after_its_delete()
-> laravel::Result<()> {
    let deployment = Deployment::new("given_generation");
    let test = async |app: Application| {
        let application = db::default_connection()?;
        let gates_of_this_release = "2026_12_20_000000_create_tenant_gates_table";
        central(|| async {
            application.schema().drop("tenant_gates").await?;
            let migrations = application.table("migrations");
            let gate = migrations.filter(col("migration").eq(gates_of_this_release));
            gate.delete().await?;
            let earlier = values! { id: "acme", data: &json!({}), generation: None::<String> };
            application.table("tenants").insert(earlier).await.map(drop)
        })
        .await?;
        app.command("migrate --force").await.assert_successful();
        let (entered, deleted) = (Notify::new(), Notify::new());
        let writes = run(tenant_id("acme"), || async {
            entered.notify_one();
            after(&deleted).await?;
            let mut transaction = db::begin().await?;
            let reach = transaction
                .scope(async |_| {
                    write(Writes::Item).await?;
                    hold().await.map_err(failed)
                })
                .await?;
            if reach == Reach::Yes {
                transaction.commit().await?;
            } else {
                transaction.rollback().await?;
            }
            Ok::<_, laravel::Error>(reach)
        });
        let delete = async {
            after(&entered).await?;
            let done = tenants::delete(tenant_id("acme")).await;
            deleted.notify_one();
            done
        };

        let (written, done) = tokio::join!(writes, delete);

        done?;
        assert_eq!(written?, Reach::Gone);
        let items = central(|| {
            db::table("items")
                .filter(col("tenant_id").eq("acme"))
                .count()
        });
        assert_eq!(items.await?, 0);
        Ok(())
    };

    deployment.run(deployed(&deployment), test).await
}

/// One command enters `acme`, and keeps the generation that it read. Another process deletes
/// `acme`, and creates it again, or only deletes it. The command's next hold gives `Gone`, and the
/// next entry of `acme` in the command reads the gate again: it gets the new tenant's generation,
/// and its hold gives `Yes`, or no generation, for an ID without a tenant. A hold of another test
/// of this binary that gives `Gone` makes each entry read the gate again too. So the test reads
/// the gate just before each change, and tries up to 50 times to see a `Gone`.
#[laravel::test]
async fn an_entry_after_a_hold_that_gave_gone_reads_the_gate_again() -> laravel::Result<()> {
    let deployment = Deployment::new("remembered");
    let test = async |_| {
        tenants::create().id(tenant_id("acme")).await?;
        let keyed = || run(tenant_id("acme"), || async { Ok(key("x")) });
        let first = keyed().await?;
        let in_another_process = async |generation: Option<&str>| {
            let deleted = [
                "DELETE FROM domains WHERE tenant_id = 'acme'",
                "DELETE FROM tenant_gates WHERE id = 'acme'",
                "DELETE FROM tenants WHERE id = 'acme'",
            ];
            for sql in deleted {
                central(|| async { db::default_connection()?.query(sql).statement().await })
                    .await?;
            }
            let Some(generation) = generation else {
                return Ok::<(), laravel::Error>(());
            };
            let row = values! { id: "acme", data: &json!({}), generation: generation };
            central(|| db::table("tenants").insert(row)).await?;
            let gate = values! { id: "acme", generation: generation };
            central(|| db::table("tenant_gates").insert(gate)).await?;
            Ok(())
        };
        let mut gone = false;
        for attempt in 0..50 {
            let second = format!("01jzzzzzzzzzzzzzzzzzzzzz{attempt:02}");
            keyed().await?;
            in_another_process(Some(&second)).await?;
            if writer(Writes::Item, None, None).await?.0 != Reach::Gone {
                continue;
            }
            gone = true;
            assert_eq!(writer(Writes::Item, None, None).await?.0, Reach::Yes);
            assert_eq!(keyed().await?, format!("tenant:acme:{second}:x"));
            assert_ne!(first, format!("tenant:acme:{second}:x"));
            break;
        }
        assert!(
            gone,
            "each of 50 entries read the gate again before its hold"
        );

        in_another_process(None).await?;
        writer(Writes::Item, None, None).await?;
        assert_eq!(keyed().await?, "tenant:acme:x");
        Ok(())
    };

    deployment.run(deployed(&deployment), test).await
}

/// A tenant's row without a gate, which another commit changes after the snapshot of the
/// transaction that holds. At REPEATABLE READ with MariaDB's snapshot isolation on, the hold's
/// read of the row fails with error 1020, and the hold gives that error: no other work holds a
/// lock there.
#[laravel::test]
async fn hold_gives_the_servers_error_for_a_changed_row_of_a_tenant_without_a_gate()
-> laravel::Result<()> {
    at_each_level(
        [
            Deployment::new("changed_df"),
            Deployment::new("changed_rc"),
            Deployment::new("changed_rr"),
            Deployment::new("changed_si"),
        ],
        async |deployment, level| {
            if engine(deployment) != Some("mariadb") || level != Level::Snapshot {
                return Ok(());
            }
            let by_hand =
                values! { id: "acme", data: &json!({}), generation: "01jf3k5f0v8xg1m7c9q2r4t6yw" };
            central(|| db::table("tenants").insert(by_hand)).await?;
            let (read, changed) = (Notify::new(), Notify::new());
            let holds = run(tenant_id("acme"), || async {
                let mut transaction = db::begin().await?;
                let held = transaction
                    .scope(async |_| {
                        let snapshot = "SELECT COUNT(*) FROM tenants";
                        db::default_connection()?
                            .query(snapshot)
                            .scalar::<i64>()
                            .await?;
                        read.notify_one();
                        after(&changed).await?;
                        Ok(hold().await)
                    })
                    .await;
                transaction.rollback().await?;
                held
            });
            let change = async {
                after(&read).await?;
                let pro = values! { data: &json!({ "plan": "pro" }) };
                let acme = db::table("tenants").filter(col("id").eq("acme"));
                central(|| acme.update(pro)).await?;
                changed.notify_one();
                Ok::<(), laravel::Error>(())
            };

            let (held, changed) = tokio::join!(holds, change);

            changed?;
            let error = held?.unwrap_err();
            assert!(error.contains("Record has changed"), "{error}");
            Ok(())
        },
    )
    .await
}

fn reads_the_gate_again_without_waiting(sql: &str) -> bool {
    sql.contains("tenant_gates") && sql.contains("nowait")
}

fn reads_the_row_of_a_tenant_without_a_gate(sql: &str) -> bool {
    sql.starts_with("select 1 from tenants")
}

/// On MySQL and MariaDB, the hold reads the gate again with `NOWAIT` when its first read skipped
/// it, and then reads the tenant's row with `NOWAIT` when the gate isn't there. The hold gives
/// `Later` for a lock that other work holds, and gives each other error of those reads.
#[laravel::test]
async fn hold_gives_each_error_of_its_reads_that_isnt_a_lock_of_other_work() -> laravel::Result<()>
{
    let deployment = Deployment::new("read_errors");
    let test = async |_| {
        if !matches!(engine(&deployment), Some("mysql" | "mariadb")) {
            return Ok(());
        }
        let by_hand =
            values! { id: "acme", data: &json!({}), generation: "01jf3k5f0v8xg1m7c9q2r4t6yw" };
        central(|| db::table("tenants").insert(by_hand)).await?;
        let away = || vec![laravel::Error::msg("the database is away")];

        let second = Injected::install(reads_the_gate_again_without_waiting);
        let (held, reads) = second
            .during(away(), run(tenant_id("acme"), hold_last))
            .await;
        assert_eq!(reads, 1);
        let error = held?.unwrap_err();
        assert!(error.contains("away"), "{error}");

        let row = Injected::install(reads_the_row_of_a_tenant_without_a_gate);
        let (held, reads) = row.during(away(), run(tenant_id("acme"), hold_last)).await;
        assert_eq!(reads, 1);
        let error = held?.unwrap_err();
        assert!(error.contains("away"), "{error}");
        Ok(())
    };

    deployment.run(deployed(&deployment), test).await
}

/// A tenant's row without a gate, which only a change by hand leaves, makes a delete refuse before
/// it changes anything: it deletes no file, keeps the tenant up, and returns the error that names
/// the fix.
#[laravel::test(app = with_databases)]
async fn a_delete_of_a_tenant_without_a_gate_deletes_no_file(
    _app: Application,
) -> laravel::Result<()> {
    let local = laravel::storage::fake("local")?;
    laravel::storage::fake("public")?;
    tenants::create().id(tenant_id("acme")).await?;
    run(tenant_id("acme"), || async {
        local
            .put(&redhaven_tenantry::path("photos/old.png"), "acme")
            .await
    })
    .await?;
    let gate = db::table("tenant_gates").filter(col("id").eq("acme"));
    central(|| gate.delete()).await?;

    let error = tenants::delete(tenant_id("acme")).await.unwrap_err();

    assert!(
        matches!(error.downcast_ref(), Some(Error::NoGate { .. })),
        "{error:#}"
    );
    local.assert_exists("tenants/acme/photos/old.png").await;
    let acme = tenants::find(tenant_id("acme")).await?.expect("acme stays");
    assert!(!acme.down);
    Ok(())
}

/// With a database for each tenant, a delete of a tenant without a gate drops no database: the
/// tenant's rows there stay.
#[laravel::test]
async fn a_delete_of_a_tenant_without_a_gate_drops_no_database() -> laravel::Result<()> {
    let deployment = Deployment::new("ungated_drop");
    let test = async |_| {
        tenants::create().id(tenant_id("acme")).await?;
        run(tenant_id("acme"), || create!(Note { body: "kept" })).await?;
        let gate = db::table("tenant_gates").filter(col("id").eq("acme"));
        central(|| gate.delete()).await?;

        let error = tenants::delete(tenant_id("acme")).await.unwrap_err();

        assert!(
            matches!(error.downcast_ref(), Some(Error::NoGate { .. })),
            "{error:#}"
        );
        assert_eq!(run(tenant_id("acme"), || Note::query().count()).await?, 1);
        Ok(())
    };

    deployment
        .run(deployed_with_databases(&deployment), test)
        .await
}

/// With `innodb_rollback_on_timeout` ON, a lock error rolls back the whole transaction on MySQL
/// and MariaDB, the application's own writes before the hold too. So the hold refuses each
/// transaction, with an error that names the fix. With the server's default, OFF, it gives `Yes`.
/// The server reads the setting at its start: the test reads which one it has.
#[laravel::test]
async fn hold_refuses_a_server_that_rolls_back_the_transaction_on_a_lock_error()
-> laravel::Result<()> {
    let deployment = Deployment::new("rollback_on_timeout");
    let test = async |_| {
        if !matches!(engine(&deployment), Some("mysql" | "mariadb")) {
            return Ok(());
        }
        tenants::create().id(tenant_id("acme")).await?;
        let setting = "SELECT @@GLOBAL.innodb_rollback_on_timeout";
        let setting = db::default_connection()?.query(setting).scalar::<i64>();
        let rolls_back = central(|| setting).await? == Some(1);

        let held = run(tenant_id("acme"), hold_last).await?;

        if rolls_back {
            let error = held.unwrap_err();
            assert!(
                error.starts_with("the server has `innodb_rollback_on_timeout` ON"),
                "{error}"
            );
        } else {
            assert_eq!(held, Ok(Reach::Yes));
        }
        Ok(())
    };

    deployment.run(deployed(&deployment), test).await
}
