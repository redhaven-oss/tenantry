//! The list of tenant tables in the database: the central table `tenant_tables`. Each process
//! records the tenant tables of its release there at boot, and a delete of a tenant reads it. So
//! a delete in any process deletes the tenant's rows in each table that a release of the
//! application named, while the table has its tenant column.
//!
//! An application here is a process of one release: the tenant tables that its provider names
//! make its release. The processes of a test share the databases of its `Deployment`, in the
//! `production` environment, so that each statement commits. An entry that a test writes into the
//! list by hand is one that another release recorded.

mod common;

use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use common::{Before, Deployment, table_migrations, tenant_id};
use laravel::config::database::ConnectionConfig;
#[expect(
    clippy::disallowed_types,
    reason = "a test drops the application's database by hand, as a person does"
)]
use laravel::db::AssertSqlSafe;
use laravel::db::{self, DatabaseError, Driver, ErrorKind, col, values};
use laravel::model::model;
use laravel::testing::prelude::*;
use redhaven_tenantry::{Error, TenantTable, TenantryServiceProvider, by, tenants};
use tokio::sync::Notify;

/// A tenant model on the application's connection, named by its name, as beside a database for
/// each tenant.
#[redhaven_tenantry::tenant_model]
#[model(connection = "app")]
pub struct Note {
    pub id: i64,
    pub tenant_id: String,
    pub body: String,
}

/// A tenant model on a connection of its own, which the processes of the tests don't have.
#[redhaven_tenantry::tenant_model]
#[model(connection = "reporting")]
pub struct Report {
    pub id: i64,
    pub tenant_id: String,
}

/// A tenant model on a connection whose name is 65 characters long, one more than the list holds.
#[redhaven_tenantry::tenant_model]
#[model(connection = "a_connection_with_a_name_of_sixty_five_characters_one_too_many_xy")]
pub struct Far {
    pub id: i64,
    pub tenant_id: String,
}

/// A release that keeps tenants and names no tenant table. Each test adds its tables.
fn release() -> TenantryServiceProvider {
    TenantryServiceProvider::new().identify(by::domain())
}

/// A process of the release of `provider`.
fn process(deployment: &Deployment, provider: TenantryServiceProvider) -> Application {
    process_with(deployment, provider, Before::watching(), None)
}

/// A process of the release of `provider`, with `before` before its provider, and `level` as the
/// first statement of each connection to the application's database.
fn process_with(
    deployment: &Deployment,
    provider: TenantryServiceProvider,
    before: Before,
    level: Option<&'static str>,
) -> Application {
    keep_warnings();
    deployment
        .configure()
        .with_migrations(table_migrations())
        .with_config(move |config, _| {
            if let Some(level) = level {
                let app = config.database.connections.get_mut("app").unwrap();
                *app = app.clone().initialize(level);
            }
        })
        .with_providers(|providers| {
            providers.add(before);
            providers.add(provider);
        })
        .create()
}

/// An application without Tenantry, on the databases of `deployment`: what a person does by hand.
fn by_hand(deployment: &Deployment) -> Application {
    deployment.configure().create()
}

/// Makes the databases of `deployment` new, and migrates them from a process that names no tenant
/// table. That process boots before the list exists, so it records again a second later, and
/// warns then of each entry of the list that it doesn't name. This waits for that record, so its
/// warn lines can't fall among the lines of the processes of the test.
async fn migrated(deployment: &Deployment) -> laravel::Result<Application> {
    let hand = by_hand(deployment);
    hand.scope(async || deployment.reset().await).await?;
    let before = Before::watching();
    let migrator = process_with(deployment, release(), before.clone(), None);
    migrator
        .scope(async || {
            migrator
                .command("migrate --force")
                .await
                .assert_successful();
        })
        .await;
    within_seconds(async || match before.tried(reads_the_list) {
        2.. => Ok(()),
        reads => Err(failed(format!("the migrator read the list {reads} times"))),
    })
    .await?;
    Ok(hand)
}

#[derive(db::FromRow, Clone, Debug, PartialEq, Eq)]
struct Listed {
    connection_name: String,
    table_name: String,
    column_name: String,
    prefix: bool,
    locked_first: bool,
}

impl fmt::Display for Listed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{}:{}.{}{}{}",
            self.connection_name,
            self.table_name,
            self.column_name,
            if self.prefix { " prefix" } else { "" },
            if self.locked_first {
                " locked first"
            } else {
                ""
            },
        )
    }
}

/// Each entry of the list, in the order of `id`, as `connection:table.column` and its marks.
async fn list(hand: &Application) -> laravel::Result<Vec<String>> {
    let listed = hand.scope(async || {
        db::table("tenant_tables")
            .select([
                "connection_name",
                "table_name",
                "column_name",
                "prefix",
                "locked_first",
            ])
            .order_by("id")
            .get::<Listed>()
            .await
    });
    Ok(listed.await?.iter().map(ToString::to_string).collect())
}

/// Writes an entry into the list, as a release that names `table` records it.
async fn enter(
    hand: &Application,
    connection: &str,
    table: &str,
    column: &str,
    locked_first: bool,
) -> laravel::Result<()> {
    hand.scope(async || {
        let entry = values! {
            connection_name: connection,
            table_name: table,
            column_name: column,
            prefix: false,
            locked_first: locked_first,
        };
        db::table("tenant_tables").insert(entry).await.map(drop)
    })
    .await
}

/// Writes a row of `tenant` into each of `tables`, with the tenant's ID as its text.
async fn write(hand: &Application, tenant: &str, tables: &[&str]) -> laravel::Result<()> {
    hand.scope(async || {
        for table in tables {
            let row = values! { tenant_id: tenant, body: tenant };
            db::table(*table).insert(row).await?;
        }
        Ok(())
    })
    .await
}

/// The rows of `tenant` in `table`.
async fn rows(hand: &Application, table: &str, tenant: &str) -> laravel::Result<u64> {
    hand.scope(async || {
        let rows = db::table(table).filter(col("tenant_id").eq(tenant));
        rows.count().await
    })
    .await
}

/// Writes a row of the tenant `tenant` into `counts`, whose tenant column is an integer.
async fn count(hand: &Application, tenant: i64) -> laravel::Result<()> {
    hand.scope(async || {
        let row = values! { tenant_id: tenant, body: "count" };
        db::table("counts").insert(row).await.map(drop)
    })
    .await
}

/// The rows of the tenant `tenant` in `counts`.
async fn counted(hand: &Application, tenant: i64) -> laravel::Result<u64> {
    hand.scope(async || {
        let rows = db::table("counts").filter(col("tenant_id").eq(tenant));
        rows.count().await
    })
    .await
}

/// Creates the tenants `ids` in `process`.
async fn create(process: &Application, ids: &[&str]) -> laravel::Result<()> {
    process
        .scope(async || {
            for id in ids {
                tenants::create().id(tenant_id(id)).await?;
            }
            Ok(())
        })
        .await
}

/// Deletes the tenant `id` in `process`, in 20 seconds at most. A delete that runs again without
/// end then fails the test, and doesn't hang it.
async fn delete(process: &Application, id: &str) -> laravel::Result<()> {
    let deleted = process.scope(async || tenants::delete(tenant_id(id)).await);

    tokio::time::timeout(Duration::from_secs(20), deleted)
        .await
        .expect("the delete ends after its last run")
}

/// Each warn line of each process of this binary. The tests run at the same moment, so each test
/// reads the lines of tables of its own.
static WARNED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Warnings;

struct Message(String);

impl tracing::field::Visit for Message {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

impl tracing::Subscriber for Warnings {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() == tracing::Level::WARN
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut message = Message(String::new());
        event.record(&mut message);
        WARNED.lock().unwrap().push(message.0);
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// Keeps each warn line from now on, in `WARNED`. Each process of a test does it before it boots.
fn keep_warnings() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        tracing::subscriber::set_global_default(Warnings).expect("no other subscriber");
    });
}

/// The warn lines that name the table `table`.
fn warned_of(table: &str) -> Vec<String> {
    let named = format!("the table `{table}` ");
    let warned = WARNED.lock().unwrap();
    warned
        .iter()
        .filter(|line| line.contains(&named))
        .cloned()
        .collect()
}

/// Creates `table` by hand, with a tenant column `tenant_id` of text.
async fn create_table(hand: &Application, table: &'static str) -> laravel::Result<()> {
    hand.scope(async || {
        db::default_connection()?
            .schema()
            .create(table, |table| {
                table.id();
                table.string("tenant_id").index();
                table.string("body");
            })
            .await
    })
    .await
}

fn reads_the_list(sql: &str) -> bool {
    sql.starts_with("select") && sql.contains("from tenant_tables")
}

fn inserts_into_the_list(sql: &str) -> bool {
    sql.starts_with("insert into") && sql.contains("tenant_tables")
}

/// The `columns` read of the framework, on each engine.
fn reads_columns(sql: &str) -> bool {
    [
        "pg_attribute",
        "information_schema.columns",
        "pragma_table_xinfo",
    ]
    .iter()
    .any(|read| sql.contains(read))
}

fn deletes_from(table: &str) -> impl Fn(&str) -> bool {
    let quoted = [format!("\"{table}\""), format!("`{table}`")];
    move |sql: &str| sql.starts_with("delete") && quoted.iter().any(|it| sql.contains(it))
}

/// A delete's lock of the tenant's gate, which starts each run of its transaction.
fn locks_the_gate(sql: &str) -> bool {
    sql.starts_with("select") && sql.contains("tenant_gates") && sql.contains("generation")
}

/// A delete's lock of the tenant's row, right after the tables that are locked first.
fn locks_the_row(sql: &str) -> bool {
    [
        "select \"id\" from \"tenants\"",
        "select `id` from `tenants`",
    ]
    .iter()
    .any(|lock| sql.starts_with(lock))
}

fn failed(error: impl Into<String>) -> laravel::Error {
    laravel::Error::new(500, std::io::Error::other(error.into()))
}

fn is_a_foreign_key_error(error: &laravel::Error) -> bool {
    let server = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error);
    server.is_some_and(|server| server.kind == ErrorKind::ForeignKeyViolation)
}

/// Waits until `notify` tells, and fails after 20 seconds, so that a test that fails ends.
async fn after(notify: &Notify) -> laravel::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), notify.notified())
        .await
        .map_err(|_| failed("the other work never got there"))
}

/// Waits until `work` gives `Ok`, for 5 seconds at most, and gives its last result.
async fn within_seconds<T>(
    mut work: impl AsyncFnMut() -> laravel::Result<T>,
) -> laravel::Result<T> {
    let started = Instant::now();
    loop {
        match work().await {
            Err(_) if started.elapsed() < Duration::from_secs(5) => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            done => return done,
        }
    }
}

/// A delete in `deleting`, which waits for a row of `notes` that other work holds, and `meanwhile`
/// during that wait. On PostgreSQL, MySQL, and MariaDB. SQLite takes one write at a time, so there
/// no write lands during a delete.
async fn during_a_delete(
    hand: &Application,
    deleting: &Application,
    reached: &Notify,
    meanwhile: impl AsyncFnOnce() -> laravel::Result<()>,
) -> (laravel::Result<()>, laravel::Result<()>) {
    during(hand, reached, delete(deleting, "acme"), meanwhile).await
}

/// Runs `the_delete` of `acme` while another connection holds the tenant's row of `notes`, and
/// `meanwhile` once `reached` tells that the delete deletes the rows of `notes`.
async fn during(
    hand: &Application,
    reached: &Notify,
    the_delete: impl Future<Output = laravel::Result<()>>,
    meanwhile: impl AsyncFnOnce() -> laravel::Result<()>,
) -> (laravel::Result<()>, laravel::Result<()>) {
    let held = Notify::new();
    let delete = async {
        after(&held).await?;
        the_delete.await
    };
    let other_work = hand.scope(async || {
        let mut config = db::default_connection()?.configuration().clone();
        config.max_connections = 1;
        let work = db::manager().connect(config)?;
        let mut holds = work.begin().await?;
        let row = "SELECT id FROM notes WHERE tenant_id = 'acme' FOR UPDATE";
        holds.query(row).select().await?;
        held.notify_one();
        after(reached).await?;
        let done = meanwhile().await;
        holds.commit().await?;
        work.close().await;
        done
    });

    tokio::join!(delete, other_work)
}

/// A process whose delete tells `reached` when it deletes the rows of `notes`.
fn waiting_at_the_notes(
    deployment: &Deployment,
    provider: TenantryServiceProvider,
) -> (Application, Arc<Notify>, Before) {
    let reached = Arc::new(Notify::new());
    let before = Before::hooking({
        let reached = Arc::clone(&reached);
        move |sql| {
            if deletes_from("notes")(sql) {
                reached.notify_one();
            }
            Ok(())
        }
    });
    let process = process_with(deployment, provider, before.clone(), None);
    (process, reached, before)
}

/// The savepoints that a process begins from now on.
fn savepoints() -> Arc<AtomicUsize> {
    let savepoints = Arc::new(AtomicUsize::new(0));
    db::manager().before_starting_transaction({
        let savepoints = Arc::clone(&savepoints);
        move |_, depth| {
            if depth > 0 {
                savepoints.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        }
    });
    savepoints
}

/// Each statement that the delete of `id` in `process` ran, and the savepoints that it began.
async fn delete_watched(
    process: &Application,
    id: &str,
) -> laravel::Result<(laravel::Result<()>, Vec<String>, usize)> {
    process
        .scope(async || {
            let statements = common::statements();
            let savepoints = savepoints();
            let deleted = tenants::delete(tenant_id(id)).await;
            let statements = statements.lock().unwrap().clone();
            let statements = statements.iter().map(|sql| sql.to_ascii_lowercase());
            Ok((
                deleted,
                statements.collect(),
                savepoints.load(Ordering::SeqCst),
            ))
        })
        .await
}

/// 1. A boot outside `testing` writes the entries of its release that the list lacks: one read of
/// the list and one insert, in one transaction, in the order of the delete. A second boot of the
/// release reads the list, and inserts nothing.
#[laravel::test]
async fn a_boot_records_the_missing_entries_once_and_a_second_boot_inserts_nothing()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_boot");
    let hand = migrated(&deployment).await?;
    let names = || release().tenant_table("notes").tenant_table("newt");

    let first = Before::watching();
    process_with(&deployment, names(), first.clone(), None)
        .boot()
        .await?;
    let second = Before::watching();
    process_with(&deployment, names(), second.clone(), None)
        .boot()
        .await?;

    assert_eq!(list(&hand).await?, [":newt.tenant_id", ":notes.tenant_id"]);
    assert_eq!(
        first.ran(reads_the_list),
        1,
        "the first boot reads the list once"
    );
    assert_eq!(
        first.ran(inserts_into_the_list),
        1,
        "one insert writes both entries"
    );
    assert_eq!(second.ran(reads_the_list), 1);
    assert_eq!(
        second.ran(inserts_into_the_list),
        0,
        "a second boot inserts nothing"
    );
    Ok(())
}

/// 3. A record runs again on a duplicate key, 3 times in all. Then the duplicate counts as another
/// error: the process refuses its writes, and the next retry, a second later, records.
#[laravel::test]
async fn a_record_runs_three_times_on_a_duplicate_key_and_then_refuses() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_duplicate");
    let hand = migrated(&deployment).await?;
    let mut duplicates = Vec::new();
    for _ in 0..3 {
        let duplicate = hand.scope(async || {
            let entry = || values! { table_name: "duplicate", column_name: "tenant_id" };
            db::table("tenant_tables").insert(entry()).await?;
            let duplicate = db::table("tenant_tables").insert(entry()).await;
            db::table("tenant_tables").delete().await?;
            Ok::<_, laravel::Error>(duplicate.expect_err("the unique key refuses a duplicate"))
        });
        duplicates.push(duplicate.await?);
    }
    assert!(duplicates.iter().all(db::is_unique_violation));
    let duplicates = Arc::new(Mutex::new(duplicates));
    let before = Before::hooking({
        let duplicates = Arc::clone(&duplicates);
        move |sql| {
            if !inserts_into_the_list(sql) {
                return Ok(());
            }
            duplicates.lock().unwrap().pop().map_or(Ok(()), Err)
        }
    });
    let process = process_with(
        &deployment,
        release().tenant_table("notes"),
        before.clone(),
        None,
    );
    process.boot().await?;

    assert_eq!(before.tried(reads_the_list), 3, "three runs at boot");
    let parent = process.scope(async || {
        let parent = values! { tenant_id: "acme" };
        db::table("parents").insert(parent).await.map(drop)
    });
    let error = parent.await.expect_err("the process refuses its writes");
    assert!(
        matches!(error.downcast_ref(), Some(Error::Unrecorded { .. })),
        "{error:#}"
    );
    within_seconds(async || {
        process
            .scope(async || {
                let parent = values! { tenant_id: "acme" };
                db::table("parents").insert(parent).await.map(drop)
            })
            .await
    })
    .await?;
    assert_eq!(list(&hand).await?, [":notes.tenant_id"]);
    Ok(())
}

/// 4. Before the first `migrate`, the list is missing, or its whole database. A boot then refuses
/// nothing, and records again each second. The first record after `migrate` commits.
#[laravel::test]
async fn a_boot_without_the_list_refuses_nothing_and_records_after_migrate() -> laravel::Result<()>
{
    let deployment = Deployment::new("tables_unmigrated");
    let hand = by_hand(&deployment);
    hand.scope(async || deployment.reset().await).await?;
    let before = Before::watching();
    let process = process_with(
        &deployment,
        release().tenant_table("notes"),
        before.clone(),
        None,
    );
    let started = Instant::now();
    process.boot().await?;

    let unrefused = process.scope(async || {
        let create = "CREATE TABLE written_before_migrate (id integer)";
        db::default_connection()?
            .query(create)
            .statement()
            .await
            .map(drop)
    });
    unrefused.await?;
    within_seconds(async || match before.tried(reads_the_list) {
        2.. => Ok(()),
        reads => Err(failed(format!("{reads} reads of the list"))),
    })
    .await?;
    assert!(
        started.elapsed() >= Duration::from_secs(1),
        "the boot's record tries again only a second later"
    );
    process
        .scope(async || {
            process.command("migrate --force").await.assert_successful();
        })
        .await;

    within_seconds(async || match list(&hand).await? {
        entries if entries == [":notes.tenant_id"] => Ok(()),
        entries => Err(failed(format!("the list is {entries:?}"))),
    })
    .await
}

/// On MySQL and MariaDB each statement of a migration commits on its own. So the migration
/// creates the list under another name with its key, and then renames it: the list never exists
/// without its key. Else a record in the moment between the table and its key, such as the retry
/// of a process that booted before `migrate`, could write an entry twice, and the key would fail.
/// Here each statement of the migration that changes the list waits 200 ms, while another process
/// inserts one entry twice in one statement, again and again.
#[laravel::test]
async fn the_list_never_exists_without_its_key() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_keyed");
    let hand = by_hand(&deployment);
    hand.scope(async || deployment.reset().await).await?;
    let slow = Before::hooking(|sql| {
        let changes = ["create", "alter", "rename"]
            .iter()
            .any(|it| sql.starts_with(it));
        if changes && sql.contains("tenant_tables") {
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    });
    let migrator = process_with(&deployment, release(), slow, None);
    let done = Arc::new(AtomicBool::new(false));
    let twice = Arc::new(AtomicUsize::new(0));
    let other = Deployment {
        name: deployment.name,
        server: deployment.server.clone(),
    };
    #[expect(
        clippy::disallowed_methods,
        reason = "the other process runs on a thread of its own, as the migration's waits block \
                  the thread of the test"
    )]
    let process = std::thread::spawn({
        let (done, twice) = (Arc::clone(&done), Arc::clone(&twice));
        move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(by_hand(&other).scope(async || {
                while !done.load(Ordering::Acquire) {
                    let entry = || {
                        values! {
                            connection_name: "",
                            table_name: "twice",
                            column_name: "tenant_id",
                            prefix: false,
                            locked_first: false,
                        }
                    };
                    let insert = db::table("tenant_tables").insert(vec![entry(), entry()]);
                    if insert.await.is_ok() {
                        twice.fetch_add(1, Ordering::AcqRel);
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }));
        }
    });

    migrator
        .scope(async || {
            migrator
                .command("migrate --force")
                .await
                .assert_successful();
        })
        .await;
    done.store(true, Ordering::Release);
    process.join().unwrap();

    assert_eq!(
        twice.load(Ordering::Acquire),
        0,
        "an insert of one entry twice committed: the list existed without its key"
    );
    Ok(())
}

/// 4. On a server, without the application's database, a boot refuses nothing either. `migrate`
/// creates the database, and the next record commits.
#[laravel::test]
async fn a_boot_without_the_database_refuses_nothing_and_records_after_migrate()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_no_database");
    let hand = by_hand(&deployment);
    let Some(_) = &deployment.server else {
        return Ok(());
    };
    hand.scope(async || {
        deployment.reset().await?;
        let server = deployment.server().unwrap();
        let drop = format!("DROP DATABASE {}", deployment.central());
        server.query(AssertSqlSafe(drop)).statement().await?;
        server.close().await;
        Ok::<_, laravel::Error>(())
    })
    .await?;
    let process = process(&deployment, release().tenant_table("notes"));
    process.boot().await?;

    let written = process.scope(async || {
        let create = "CREATE TABLE written_before_migrate (id integer)";
        db::default_connection()?
            .query(create)
            .statement()
            .await
            .map(drop)
    });
    let error = written.await.expect_err("the server has no database");
    assert!(error.downcast_ref::<Error>().is_none(), "{error:#}");
    process
        .scope(async || {
            process.command("migrate --force").await.assert_successful();
        })
        .await;

    within_seconds(async || match list(&hand).await? {
        entries if entries == [":notes.tenant_id"] => Ok(()),
        entries => Err(failed(format!("the list is {entries:?}"))),
    })
    .await
}

/// 5. After another error at boot, the process refuses each statement that isn't a read with
/// `Unrecorded`. Reads pass, and so do the begin, the commit, and the rollback of a transaction.
/// The first retry that commits ends the refusal.
#[laravel::test]
async fn after_another_error_at_boot_writes_wait_for_the_first_record() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_refused");
    let hand = migrated(&deployment).await?;
    let unreadable = Arc::new(AtomicBool::new(true));
    let before = Before::hooking({
        let unreadable = Arc::clone(&unreadable);
        move |sql| {
            if reads_the_list(sql) && unreadable.load(Ordering::SeqCst) {
                return Err(failed("the list is unreadable"));
            }
            Ok(())
        }
    });
    let process = process_with(&deployment, release().tenant_table("notes"), before, None);
    process.boot().await?;

    let parent = || async {
        let parent = values! { tenant_id: "acme" };
        db::table("parents").insert(parent).await.map(drop)
    };
    process
        .scope(async || {
            let error = parent().await.expect_err("the process refuses its writes");
            let Some(Error::Unrecorded { cause }) = error.downcast_ref() else {
                panic!("{error:#}");
            };
            assert!(cause.contains("the list is unreadable"), "{cause}");
            assert!(
                error.to_string().contains("tries again each second"),
                "{error}"
            );
            db::table("parents").count().await?;
            db::transaction(async |_| db::table("parents").count().await).await?;
            let mut rolled_back = db::begin().await?;
            rolled_back
                .scope(async |_| db::table("parents").count().await)
                .await?;
            rolled_back.rollback().await?;
            Ok::<_, laravel::Error>(())
        })
        .await?;
    unreadable.store(false, Ordering::SeqCst);

    within_seconds(async || process.scope(async || parent().await).await).await?;
    assert_eq!(list(&hand).await?, [":notes.tenant_id"]);
    Ok(())
}

/// 5. The refusal covers each connection that a tenant table of the release names, and no other.
#[laravel::test]
async fn after_another_error_at_boot_only_the_connections_of_tenant_tables_refuse_writes()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_elsewhere_refused");
    migrated(&deployment).await?;
    let unreadable = Before::hooking(|sql| {
        if reads_the_list(sql) {
            return Err(failed("the list is unreadable"));
        }
        Ok(())
    });
    let central = deployment.url(&deployment.central());
    let process = deployment
        .configure()
        .with_migrations(table_migrations())
        .with_config(move |config, _| {
            for name in ["reporting", "elsewhere"] {
                let connection = ConnectionConfig::new(central.clone());
                config.database.add_connection(name, connection);
            }
        })
        .with_providers(|providers| {
            providers.add(unreadable);
            providers.add(release().tenant_model::<Report>());
        })
        .create();

    process
        .scope(async || {
            let on = async |name: &str| {
                let parent = values! { tenant_id: "acme" };
                db::connection(name)?
                    .table("parents")
                    .insert(parent)
                    .await
                    .map(drop)
            };
            let error = on("reporting")
                .await
                .expect_err("`reports` is on `reporting`");
            assert!(
                matches!(error.downcast_ref(), Some(Error::Unrecorded { .. })),
                "{error:#}"
            );
            on("elsewhere").await
        })
        .await
}

fn in_testing() -> Application {
    common::configure()
        .with_migrations(table_migrations())
        .with_providers(|providers| {
            providers.add(release().tenant_table("notes").tenant_table("newt"));
        })
        .refresh_database()
        .create()
}

/// 6. In the `testing` environment, a boot records nothing, and a delete reads no list.
#[laravel::test(app = in_testing)]
async fn in_testing_nothing_is_recorded_and_a_delete_reads_no_list(
    _app: Application,
) -> laravel::Result<()> {
    assert_eq!(db::table("tenant_tables").count().await?, 0);
    tenants::create().id(tenant_id("acme")).await?;
    let statements = common::statements();
    tenants::delete(tenant_id("acme")).await?;

    let statements = statements.lock().unwrap();
    let read = statements.iter().find(|sql| sql.contains("tenant_tables"));
    assert_eq!(read, None, "the delete reads no list");
    Ok(())
}

/// 7. Each column of the list is NOT NULL, so its unique key admits no duplicate. `Notes` and
/// `notes` are two entries: on MySQL and MariaDB too, where the list's text is `utf8mb4_bin`.
#[laravel::test]
async fn each_column_of_the_list_is_not_null_and_names_differ_by_their_case() -> laravel::Result<()>
{
    let deployment = Deployment::new("tables_columns");
    let hand = migrated(&deployment).await?;
    process(&deployment, release().tenant_table("Notes"))
        .boot()
        .await?;
    process(&deployment, release().tenant_table("notes"))
        .boot()
        .await?;

    let columns = hand.scope(async || {
        let connection = db::default_connection()?;
        connection.schema().columns("tenant_tables").await
    });
    let columns = columns.await?;
    assert_eq!(columns.len(), 6);
    for column in &columns {
        assert!(!column.nullable, "`{}` is NOT NULL", column.name);
    }
    assert_eq!(list(&hand).await?, [":Notes.tenant_id", ":notes.tenant_id"]);
    Ok(())
}

/// 8. An entry on the application's connection is stored with the connection `''`, also when a
/// tenant model names the connection by its name.
#[laravel::test]
async fn an_entry_that_names_the_applications_connection_is_stored_with_no_name()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_connection");
    let hand = migrated(&deployment).await?;
    process(&deployment, release().tenant_model::<Note>())
        .boot()
        .await?;
    process(&deployment, release().tenant_table("newt"))
        .boot()
        .await?;

    assert_eq!(list(&hand).await?, [":notes.tenant_id", ":newt.tenant_id"]);
    Ok(())
}

/// An entry on another connection is stored with the name of the connection, so that a delete in
/// any process deletes there.
#[laravel::test]
async fn an_entry_on_another_connection_is_stored_with_its_name() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_other_connection");
    let hand = migrated(&deployment).await?;
    process(&deployment, release().tenant_model::<Report>())
        .boot()
        .await?;

    assert_eq!(list(&hand).await?, ["reporting:reports.tenant_id"]);
    Ok(())
}

/// The list holds a connection's or a column's name of 64 characters, and a table's of 255. A
/// release with a longer name refuses to boot, also in `testing`, with an error that names the
/// limit: else each record would fail on the name, at each boot.
#[laravel::test]
async fn a_name_longer_than_the_list_holds_refuses_the_boot() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_long_names");
    let hand = migrated(&deployment).await?;
    let column = |length| "c".repeat(length);
    let table = |length| "t".repeat(length);
    let fits = release()
        .tenant_table(TenantTable::new("notes").column(column(64)))
        .tenant_table(TenantTable::new(table(255)));
    process(&deployment, fits).boot().await?;
    assert_eq!(list(&hand).await?.len(), 2);

    let long_column = release().tenant_table(TenantTable::new("notes").column(column(65)));
    let long_table = release().tenant_table(TenantTable::new(table(256)));
    let far = release().tenant_model::<Far>();
    for (provider, what, length, limit) in [
        (long_column, "column", 65, 64),
        (long_table, "table", 256, 255),
        (far, "connection", 65, 64),
    ] {
        let process = deployment
            .configure()
            .with_env("APP_ENV", "testing")
            .with_providers(|providers| {
                providers.add(provider);
            })
            .create();
        let error = process.boot().await.expect_err("the name is too long");
        let Some(Error::LongName {
            what: named,
            length: has,
            limit: holds,
            ..
        }) = error.downcast_ref::<Error>()
        else {
            panic!("{error:#}");
        };
        assert_eq!((*named, *has, *holds), (what, length, limit), "{error:#}");
    }
    Ok(())
}

/// A boot that can't read the columns of a table of another release writes a warn line with the
/// error. A delete reads them again, and fails while it can't.
#[laravel::test]
async fn a_boot_that_cant_read_the_columns_of_an_entry_warns_with_the_error() -> laravel::Result<()>
{
    let deployment = Deployment::new("tables_unread_columns");
    let hand = migrated(&deployment).await?;
    create_table(&hand, "unread").await?;
    enter(&hand, "", "unread", "tenant_id", false).await?;
    let refused = Before::hooking(|sql| {
        if reads_columns(sql) {
            return Err(failed("the columns are out of reach"));
        }
        Ok(())
    });
    let process = process_with(&deployment, release().tenant_table("notes"), refused, None);

    process.boot().await?;

    let warned = warned_of("unread");
    assert_eq!(warned.len(), 1, "{warned:?}");
    assert!(
        warned[0].contains("couldn't read its columns: the columns are out of reach"),
        "{warned:?}"
    );
    Ok(())
}

/// On MySQL and MariaDB, a migration of the list that stopped after it made the table under its
/// other name, and before the rename, runs again from the start.
#[laravel::test]
async fn the_migration_of_the_list_runs_again_after_it_stopped_before_the_rename()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_stopped_migration");
    let hand = by_hand(&deployment);
    hand.scope(async || {
        deployment.reset().await?;
        let connection = db::default_connection()?;
        let left = "CREATE TABLE tenant_tables_without_a_name (id integer)";
        connection.query(left).statement().await.map(drop)
    })
    .await?;
    let migrator = process(&deployment, release());

    migrator
        .scope(async || {
            migrator
                .command("migrate --force")
                .await
                .assert_successful();
        })
        .await;

    enter(&hand, "", "notes", "tenant_id", false).await?;
    let twice = enter(&hand, "", "notes", "tenant_id", false).await;
    assert!(twice.is_err(), "the list has its key");
    Ok(())
}

/// An entry whose table differs only in case from a table of the release is an entry of its own.
/// On an engine that finds the table by either name, the delete deletes the rows twice, and
/// succeeds.
#[laravel::test]
async fn an_entry_whose_name_differs_by_case_leaves_the_delete_whole() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_case");
    let hand = migrated(&deployment).await?;
    let notes = process(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme"]).await?;
    write(&hand, "acme", &["notes"]).await?;
    enter(&hand, "", "Notes", "tenant_id", false).await?;

    delete(&notes, "acme").await?;

    assert_eq!(rows(&hand, "notes", "acme").await?, 0);
    Ok(())
}

/// 9. A join table is one entry for each key, with `prefix`. A process of a release that doesn't
/// name it deletes each row with a key of the tenant.
#[laravel::test]
async fn a_join_table_is_an_entry_for_each_key_and_loses_the_rows_of_the_prefix()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_join");
    let hand = migrated(&deployment).await?;
    let join = TenantTable::join("label_note", ["label_id", "note_id"]);
    let joins = process(&deployment, release().tenant_table(join));
    create(&joins, &["acme", "globex"]).await?;
    hand.scope(async || {
        for (label_id, note_id) in [
            ("acme.1", "acme.2"),
            ("globex.3", "acme.4"),
            ("globex.5", "globex.6"),
            ("acme_1.7", "acme-.8"),
        ] {
            let row = values! { label_id: label_id, note_id: note_id };
            db::table("label_note").insert(row).await?;
        }
        Ok::<_, laravel::Error>(())
    })
    .await?;

    delete(&process(&deployment, release()), "acme").await?;

    assert_eq!(
        list(&hand).await?,
        [":label_note.label_id prefix", ":label_note.note_id prefix"]
    );
    let left = hand.scope(async || {
        db::table("label_note")
            .order_by("label_id")
            .pluck::<String>("label_id")
            .await
    });
    assert_eq!(left.await?, ["acme_1.7", "globex.5"]);
    Ok(())
}

/// The position of the first statement that `at` picks.
fn at(statements: &[String], at: impl Fn(&str) -> bool) -> usize {
    statements
        .iter()
        .position(|sql| at(sql))
        .expect("the delete runs the statement")
}

/// 10. Two entries of one table that differ only in `locked_first` mark the table, so the delete
/// deletes it right after it locks the gate, before it locks the tenant's row, and once.
#[laravel::test]
async fn a_table_with_two_entries_that_differ_in_the_mark_is_deleted_before_the_tenants_row()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_two_marks");
    let hand = migrated(&deployment).await?;
    let notes = process(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme"]).await?;
    enter(&hand, "", "newt", "tenant_id", false).await?;
    enter(&hand, "", "newt", "tenant_id", true).await?;
    write(&hand, "acme", &["notes", "newt"]).await?;

    let (deleted, statements, _) = delete_watched(&notes, "acme").await?;
    deleted?;

    let newt = at(&statements, deletes_from("newt"));
    assert!(at(&statements, locks_the_gate) < newt && newt < at(&statements, locks_the_row));
    let of_newt = statements.iter().filter(|sql| deletes_from("newt")(sql));
    assert_eq!(of_newt.count(), 1, "the delete deletes the table once");
    assert_eq!(rows(&hand, "newt", "acme").await?, 0);
    Ok(())
}

/// 17. The delete deletes each live entry marked `locked_first` that its release doesn't name
/// right after it locks the gate, before it locks the tenant's row. An entry on another table
/// that no entry marks goes after the row.
#[laravel::test]
async fn a_marked_entry_that_the_release_doesnt_name_is_deleted_before_the_tenants_row()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_marked");
    let hand = migrated(&deployment).await?;
    let notes = process(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme", "globex"]).await?;
    enter(&hand, "", "newt", "tenant_id", true).await?;
    enter(&hand, "", "parents", "tenant_id", false).await?;
    write(&hand, "acme", &["notes", "newt"]).await?;
    write(&hand, "globex", &["newt"]).await?;
    let parent = hand.scope(async || {
        let row = values! { tenant_id: "acme" };
        db::table("parents").insert(row).await.map(drop)
    });
    parent.await?;

    let (deleted, statements, _) = delete_watched(&notes, "acme").await?;
    deleted?;

    let newt = at(&statements, deletes_from("newt"));
    let row = at(&statements, locks_the_row);
    assert!(at(&statements, locks_the_gate) < newt && newt < row);
    let parents = at(&statements, deletes_from("parents"));
    assert!(row < parents, "no entry marks `parents`");
    assert_eq!(rows(&hand, "parents", "acme").await?, 0);
    assert_eq!(rows(&hand, "newt", "acme").await?, 0);
    assert_eq!(rows(&hand, "newt", "globex").await?, 1);
    Ok(())
}

/// 17. A table is named by a release when the release deletes the same rows there: the same
/// connection, table, column, and prefix. The mark is the table's own, from any of its entries. So
/// an entry of `remarked` marked by another release warns of nothing in a release that names
/// `remarked` unmarked, and its delete runs no savepoint. `remarked` still goes before the
/// tenant's row.
#[laravel::test]
async fn a_table_that_the_release_names_with_another_mark_is_named_and_goes_first()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_mark_changed");
    let hand = migrated(&deployment).await?;
    create_table(&hand, "remarked").await?;
    enter(&hand, "", "remarked", "tenant_id", true).await?;
    let names = release().tenant_table("remarked").tenant_table("notes");
    let remarked = process(&deployment, names);
    create(&remarked, &["acme"]).await?;
    write(&hand, "acme", &["remarked", "notes"]).await?;

    let (deleted, statements, savepoints) = delete_watched(&remarked, "acme").await?;
    deleted?;

    assert_eq!(
        list(&hand).await?,
        [
            ":remarked.tenant_id locked first",
            ":notes.tenant_id",
            ":remarked.tenant_id"
        ]
    );
    assert!(
        warned_of("remarked").is_empty(),
        "the release names `remarked`"
    );
    assert_eq!(savepoints, 0, "every table is one that the release names");
    let remarked = at(&statements, deletes_from("remarked"));
    assert!(
        remarked < at(&statements, locks_the_row),
        "an entry marks `remarked`"
    );
    assert_eq!(rows(&hand, "remarked", "acme").await?, 0);
    assert_eq!(rows(&hand, "notes", "acme").await?, 0);
    Ok(())
}

/// 11. An entry on a connection that the process doesn't have stops the delete before it changes
/// anything, with `UnreachableTenantTable`. The tenant stays whole and up.
#[laravel::test]
async fn an_entry_on_a_connection_that_the_process_lacks_stops_the_delete() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_unreachable");
    let hand = migrated(&deployment).await?;
    let notes = process(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme"]).await?;
    enter(&hand, "reporting", "visits", "tenant_id", false).await?;
    write(&hand, "acme", &["notes"]).await?;

    let error = delete(&notes, "acme")
        .await
        .expect_err("the delete refuses");

    let Some(Error::UnreachableTenantTable {
        id,
        connection,
        table,
    }) = error.downcast_ref()
    else {
        panic!("{error:#}");
    };
    assert_eq!(
        (id.as_str(), &**connection, &**table),
        ("acme", "reporting", "visits")
    );
    assert!(
        error
            .to_string()
            .contains("delete the tenant from a process that has the connection")
    );
    assert_eq!(rows(&hand, "notes", "acme").await?, 1);
    let up = notes.scope(async || tenants::find(tenant_id("acme")).await);
    assert!(
        !up.await?.expect("the tenant stays").down,
        "the tenant stays up"
    );
    Ok(())
}

/// 12. An entry on a connection that the process doesn't have, recorded during the delete, fails
/// the run when the read at the end of the transaction finds it. The tenant stays down, with its
/// rows.
#[laravel::test]
async fn an_unreachable_entry_that_only_the_late_read_finds_fails_the_run() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_late_unreachable");
    if deployment.server.is_none() {
        return Ok(());
    }
    let hand = migrated(&deployment).await?;
    let (notes, reached, _) = waiting_at_the_notes(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme"]).await?;
    write(&hand, "acme", &["notes", "newt"]).await?;

    let (deleted, meanwhile) = during_a_delete(&hand, &notes, &reached, async || {
        enter(&hand, "reporting", "visits", "tenant_id", false).await
    })
    .await;
    meanwhile?;

    let error = deleted.expect_err("the late read finds the entry");
    assert!(
        matches!(
            error.downcast_ref(),
            Some(Error::UnreachableTenantTable { .. })
        ),
        "{error:#}"
    );
    assert_eq!(rows(&hand, "notes", "acme").await?, 1);
    let down = notes.scope(async || tenants::find(tenant_id("acme")).await);
    assert!(
        down.await?.expect("the tenant stays").down,
        "the tenant stays down"
    );
    Ok(())
}

/// The rows of `acme` and `globex` in `notes` and `newt`, of two tenants that a process of the
/// release that names both tables created.
async fn acme_and_globex_in_both_tables(
    deployment: &Deployment,
    hand: &Application,
) -> laravel::Result<()> {
    let both = process(
        deployment,
        release().tenant_table("notes").tenant_table("newt"),
    );
    create(&both, &["acme", "globex"]).await?;
    for id in ["acme", "globex"] {
        write(hand, id, &["notes", "newt"]).await?;
    }
    Ok(())
}

async fn rows_left(hand: &Application) -> laravel::Result<[u64; 4]> {
    Ok([
        rows(hand, "notes", "acme").await?,
        rows(hand, "newt", "acme").await?,
        rows(hand, "notes", "globex").await?,
        rows(hand, "newt", "globex").await?,
    ])
}

/// 13. After a rollback, a process of the release before deletes the tenant's rows in a live
/// table that a later release added. A release that stops naming the table on purpose is the same
/// code beside the same database, so it does the same.
#[laravel::test]
async fn after_a_rollback_the_release_before_deletes_the_rows_of_a_later_table()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_rollback");
    let hand = migrated(&deployment).await?;
    acme_and_globex_in_both_tables(&deployment, &hand).await?;

    delete(
        &process(&deployment, release().tenant_table("notes")),
        "acme",
    )
    .await?;

    assert_eq!(rows_left(&hand).await?, [0, 0, 1, 1]);
    Ok(())
}

/// 13. During a deploy, a process of the release before, which booted before the new release
/// recorded its table, deletes the tenant's rows there.
#[laravel::test]
async fn during_a_deploy_a_process_of_the_release_before_deletes_the_rows_of_the_new_table()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_deploy");
    let hand = migrated(&deployment).await?;
    let before = process(&deployment, release().tenant_table("notes"));
    before.boot().await?;
    assert_eq!(list(&hand).await?, [":notes.tenant_id"]);
    acme_and_globex_in_both_tables(&deployment, &hand).await?;

    delete(&before, "acme").await?;

    assert_eq!(rows_left(&hand).await?, [0, 0, 1, 1]);
    Ok(())
}

/// 14. A release that names no tenant table deletes the tenant's rows of each live entry, and its
/// boot writes the warn line of each.
#[laravel::test]
async fn a_release_that_names_no_table_deletes_each_live_entry_and_warns_of_each()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_none");
    let hand = migrated(&deployment).await?;
    create_table(&hand, "warned_first").await?;
    create_table(&hand, "warned_second").await?;
    let names = release()
        .tenant_table("warned_first")
        .tenant_table("warned_second");
    create(&process(&deployment, names), &["acme", "globex"]).await?;
    for id in ["acme", "globex"] {
        write(&hand, id, &["warned_first", "warned_second"]).await?;
    }
    assert_eq!(warned_of("warned_first").len(), 0);

    delete(&process(&deployment, release()), "acme").await?;

    for table in ["warned_first", "warned_second"] {
        assert_eq!(rows(&hand, table, "acme").await?, 0);
        assert_eq!(rows(&hand, table, "globex").await?, 1);
        assert_eq!(warned_of(table).len(), 1, "{table}");
    }
    Ok(())
}

/// 15. An entry whose table or tenant column a migration dropped is no longer live: the delete
/// skips it, and a boot writes no line for it.
#[laravel::test]
async fn an_entry_whose_table_or_column_is_gone_is_skipped_and_never_warned_of()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_gone");
    let hand = migrated(&deployment).await?;
    create_table(&hand, "gone_table").await?;
    create_table(&hand, "gone_column").await?;
    let names = release()
        .tenant_table("gone_table")
        .tenant_table("gone_column");
    create(&process(&deployment, names), &["acme"]).await?;
    write(&hand, "acme", &["gone_column"]).await?;
    hand.scope(async || {
        let connection = db::default_connection()?;
        connection.schema().drop("gone_table").await?;
        connection
            .schema()
            .alter("gone_column", |table| {
                table.rename_column("tenant_id", "owner_id");
            })
            .await
    })
    .await?;

    delete(&process(&deployment, release()), "acme").await?;

    let kept = hand.scope(async || {
        let kept = db::table("gone_column").filter(col("owner_id").eq("acme"));
        kept.count().await
    });
    assert_eq!(
        kept.await?,
        1,
        "the row stays: its table is no tenant table now"
    );
    assert_eq!(warned_of("gone_table").len(), 0);
    assert_eq!(warned_of("gone_column").len(), 0);
    Ok(())
}

/// 16. A boot writes the warn line once for each live entry that its release doesn't name, with
/// the connection, the table, and the column. A boot of a release that names each entry reads no
/// columns. An entry on a connection that the process doesn't have isn't read at boot.
#[laravel::test]
async fn a_boot_warns_once_of_each_live_entry_that_its_release_doesnt_name() -> laravel::Result<()>
{
    let deployment = Deployment::new("tables_warns");
    let hand = migrated(&deployment).await?;
    create_table(&hand, "warned_once").await?;
    let named = Before::watching();
    let naming = || release().tenant_table("warned_once");
    process_with(&deployment, naming(), Before::watching(), None)
        .boot()
        .await?;
    process_with(&deployment, naming(), named.clone(), None)
        .boot()
        .await?;
    enter(&hand, "reporting", "warned_far", "tenant_id", false).await?;

    let unnamed = Before::watching();
    process_with(&deployment, release(), unnamed.clone(), None)
        .boot()
        .await?;

    assert_eq!(named.ran(reads_columns), 0, "each entry is named");
    assert_eq!(
        unnamed.ran(reads_columns),
        1,
        "the entry on `reporting` isn't read"
    );
    assert_eq!(
        warned_of("warned_once"),
        [
            "the table `warned_once` on the connection `app` is a tenant table of another release, \
          and this release doesn't name it; this process deletes a tenant's rows there while it \
          has the column `tenant_id`. That is expected in a process of the release before during \
          a deploy, and after a rollback. If this release stopped naming it on purpose, rename or \
          drop that column in a migration to keep the rows."
        ]
    );
    assert_eq!(warned_of("warned_far").len(), 0);
    Ok(())
}

/// 18. When the first read finds no live entry that the release doesn't name, the delete deletes
/// the tables of its release as before, without a savepoint.
#[laravel::test]
async fn a_delete_without_a_live_entry_that_its_release_doesnt_name_runs_no_savepoint()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_no_savepoint");
    let hand = migrated(&deployment).await?;
    let both = process(
        &deployment,
        release().tenant_table("notes").tenant_table("newt"),
    );
    create(&both, &["acme"]).await?;
    enter(&hand, "", "gone", "tenant_id", false).await?;
    write(&hand, "acme", &["notes", "newt"]).await?;

    let (deleted, statements, savepoints) = delete_watched(&both, "acme").await?;
    deleted?;

    assert_eq!(savepoints, 0);
    assert_eq!(
        statements.iter().filter(|sql| reads_the_list(sql)).count(),
        2
    );
    assert_eq!(rows(&hand, "newt", "acme").await?, 0);
    Ok(())
}

async fn parent_and_child_of_acme(
    deployment: &Deployment,
    hand: &Application,
    names: TenantryServiceProvider,
) -> laravel::Result<Application> {
    let process = process(deployment, names);
    create(&process, &["acme"]).await?;
    hand.scope(async || {
        let parent = values! { tenant_id: "acme" };
        let parent = db::table("parents").insert_get_id(parent, "id").await?;
        let child = values! { tenant_id: "acme", parent_id: parent };
        db::table("children").insert(child).await.map(drop)
    })
    .await?;
    Ok(process)
}

/// 19. When the first read finds a live entry that the release doesn't name, the delete deletes
/// each table in passes, each in a savepoint: a table that a foreign key keeps waits for the next
/// pass. So a table of the release that refers to the entry's table goes first.
#[laravel::test]
async fn a_table_of_the_release_that_refers_to_the_table_of_an_entry_goes_first()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_refers_to_entry");
    let hand = migrated(&deployment).await?;
    let names = release().tenant_table("children");
    let children = parent_and_child_of_acme(&deployment, &hand, names).await?;
    enter(&hand, "", "parents", "tenant_id", false).await?;

    let (deleted, _, savepoints) = delete_watched(&children, "acme").await?;
    deleted?;

    assert_eq!(rows(&hand, "children", "acme").await?, 0);
    assert_eq!(rows(&hand, "parents", "acme").await?, 0);
    assert_eq!(
        savepoints, 3,
        "parents, then children, then parents in the next pass"
    );
    Ok(())
}

/// 19. The table of an entry that refers to a table of the release goes first too.
#[laravel::test]
async fn the_table_of_an_entry_that_refers_to_a_table_of_the_release_goes_first()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_entry_refers");
    let hand = migrated(&deployment).await?;
    let names = release().tenant_table("parents");
    let parents = parent_and_child_of_acme(&deployment, &hand, names).await?;
    enter(&hand, "", "children", "tenant_id", false).await?;

    delete(&parents, "acme").await?;

    assert_eq!(rows(&hand, "children", "acme").await?, 0);
    assert_eq!(rows(&hand, "parents", "acme").await?, 0);
    Ok(())
}

/// 19. A chain of three tables of entries, each of which refers to the one before, goes in three
/// passes, in the reverse of the list's order.
#[laravel::test]
async fn a_chain_of_three_tables_goes_in_three_passes() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_chain");
    let hand = migrated(&deployment).await?;
    let names = release().tenant_table("parents");
    parent_and_child_of_acme(&deployment, &hand, names).await?;
    hand.scope(async || {
        let child = db::table("children").filter(col("tenant_id").eq("acme"));
        let child = child.value::<i64>("id").await?;
        let grandchild = values! { tenant_id: "acme", child_id: child };
        db::table("grandchildren")
            .insert(grandchild)
            .await
            .map(drop)
    })
    .await?;
    for table in ["children", "grandchildren"] {
        enter(&hand, "", table, "tenant_id", false).await?;
    }
    let older = process(&deployment, release());

    let (deleted, _, savepoints) = delete_watched(&older, "acme").await?;
    deleted?;

    for table in ["parents", "children", "grandchildren"] {
        assert_eq!(rows(&hand, table, "acme").await?, 0, "{table}");
    }
    assert_eq!(savepoints, 6, "three tables, then two, then one");
    Ok(())
}

/// 20. A cycle of foreign keys across a table of the release and the table of an entry can't be
/// deleted in any order. The delete fails with the foreign key error, and every row stays.
#[laravel::test]
async fn a_cycle_across_a_table_of_the_release_and_an_entry_fails_and_keeps_every_row()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_cycle");
    let hand = migrated(&deployment).await?;
    let hens = process(&deployment, release().tenant_table("hens"));
    create(&hens, &["acme"]).await?;
    enter(&hand, "", "eggs", "tenant_id", false).await?;
    hand.scope(async || {
        let hen = db::table("hens").insert_get_id(values! { tenant_id: "acme" }, "id");
        let hen = hen.await?;
        let egg = values! { tenant_id: "acme", hen_id: hen };
        let egg = db::table("eggs").insert_get_id(egg, "id").await?;
        let laid = db::table("hens").filter(col("id").eq(hen));
        laid.update(values! { egg_id: egg }).await.map(drop)
    })
    .await?;

    let error = delete(&hens, "acme")
        .await
        .expect_err("no order deletes a cycle");

    assert!(is_a_foreign_key_error(&error), "{error:#}");
    assert_eq!(rows(&hand, "hens", "acme").await?, 1);
    assert_eq!(rows(&hand, "eggs", "acme").await?, 1);
    let kept = hens.scope(async || tenants::find(tenant_id("acme")).await);
    assert!(kept.await?.is_some(), "the tenant's row stays");
    Ok(())
}

/// An error in a pass that isn't a foreign key's fails the run at once, and the tenant keeps its
/// rows. A later pass would run the statement again, in a transaction that the error can have
/// ended, as a deadlock ends it on MySQL and MariaDB.
#[laravel::test]
async fn an_error_in_a_pass_that_isnt_a_foreign_keys_fails_the_run() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_pass_error");
    let hand = migrated(&deployment).await?;
    let newer = process(&deployment, release().tenant_table("newt"));
    create(&newer, &["acme"]).await?;
    write(&hand, "acme", &["newt"]).await?;
    let failed_once = AtomicBool::new(false);
    let full = Before::hooking(move |sql| {
        if deletes_from("newt")(sql) && !failed_once.swap(true, Ordering::AcqRel) {
            return Err(failed("the disk of the server is full"));
        }
        Ok(())
    });
    let older = process_with(&deployment, release(), full, None);

    let error = delete(&older, "acme").await.unwrap_err();

    assert!(
        format!("{error:#}").contains("the disk of the server is full"),
        "{error:#}"
    );
    assert_eq!(rows(&hand, "newt", "acme").await?, 1);
    Ok(())
}

/// 21. An entry that a release records during the delete is found by the read at the end of the
/// transaction. The delete reads its columns, checks the type of its tenant column, and deletes it
/// in a savepoint.
#[laravel::test]
async fn an_entry_recorded_during_the_delete_is_deleted_after_the_late_read() -> laravel::Result<()>
{
    let deployment = Deployment::new("tables_recorded_late");
    if deployment.server.is_none() {
        return Ok(());
    }
    let hand = migrated(&deployment).await?;
    let (notes, reached, before) =
        waiting_at_the_notes(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme"]).await?;
    write(&hand, "acme", &["notes", "newt"]).await?;
    count(&hand, 0).await?;

    let (deleted, meanwhile) = notes
        .scope(async || {
            let savepoints = savepoints();
            let done = during_a_delete(&hand, &notes, &reached, async || {
                enter(&hand, "", "newt", "tenant_id", false).await?;
                enter(&hand, "", "counts", "tenant_id", false).await
            })
            .await;
            assert_eq!(savepoints.load(Ordering::SeqCst), 2, "one for each entry");
            Ok::<_, laravel::Error>(done)
        })
        .await?;
    meanwhile?;
    deleted?;

    let ran = before.ran.lock().unwrap().clone();
    let late = ran.iter().rposition(|sql| reads_the_list(sql)).unwrap();
    let after_it = &ran[late..];
    assert_eq!(after_it.iter().filter(|sql| reads_columns(sql)).count(), 2);
    assert_eq!(
        after_it
            .iter()
            .filter(|sql| deletes_from("counts")(sql))
            .count(),
        0
    );
    assert_eq!(rows(&hand, "newt", "acme").await?, 0);
    assert_eq!(
        counted(&hand, 0).await?,
        1,
        "a text ID holds no row of an integer column"
    );
    Ok(())
}

/// 21. An entry that the first read found without its table, whose table a migration of a newer
/// release creates and fills during the delete, is live at the late read: its rows go. A new
/// release records its tables at boot, and only then runs its migration.
#[laravel::test]
async fn an_entry_whose_table_comes_after_the_first_read_loses_its_rows() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_backfilled");
    if deployment.server.is_none() {
        return Ok(());
    }
    let hand = migrated(&deployment).await?;
    let (notes, reached, _) = waiting_at_the_notes(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme"]).await?;
    write(&hand, "acme", &["notes"]).await?;
    enter(&hand, "", "backfilled", "tenant_id", false).await?;

    let (deleted, meanwhile) = during_a_delete(&hand, &notes, &reached, async || {
        create_table(&hand, "backfilled").await?;
        write(&hand, "acme", &["backfilled"]).await
    })
    .await;
    meanwhile?;
    deleted?;

    assert_eq!(
        rows(&hand, "backfilled", "acme").await?,
        0,
        "the table is live at the late read"
    );
    Ok(())
}

/// 21. A table of the release that its migration creates and fills during the delete loses its
/// rows too, as the delete reads its columns at its place.
#[laravel::test]
async fn a_table_of_the_release_that_comes_during_the_delete_loses_its_rows() -> laravel::Result<()>
{
    let deployment = Deployment::new("tables_own_backfilled");
    if deployment.server.is_none() {
        return Ok(());
    }
    let hand = migrated(&deployment).await?;
    let names = release().tenant_table("backfilled").tenant_table("notes");
    let (notes, reached, _) = waiting_at_the_notes(&deployment, names);
    create(&notes, &["acme"]).await?;
    write(&hand, "acme", &["notes"]).await?;

    let (deleted, meanwhile) = during_a_delete(&hand, &notes, &reached, async || {
        create_table(&hand, "backfilled").await?;
        write(&hand, "acme", &["backfilled"]).await
    })
    .await;
    meanwhile?;
    deleted?;

    assert_eq!(rows(&hand, "backfilled", "acme").await?, 0);
    Ok(())
}

/// 22. When the tables of the release ran without savepoints, and one failed on the foreign key
/// of an entry recorded during the delete, the run fails, and the next run starts with the first
/// read again. It finds the entry, and deletes every table.
#[laravel::test]
async fn the_run_after_a_foreign_key_of_a_new_entry_starts_at_the_first_read() -> laravel::Result<()>
{
    let deployment = Deployment::new("tables_rerun");
    if deployment.server.is_none() {
        return Ok(());
    }
    let hand = migrated(&deployment).await?;
    let names = release().tenant_table("parents").tenant_table("notes");
    let (notes, reached, before) = waiting_at_the_notes(&deployment, names);
    create(&notes, &["acme"]).await?;
    write(&hand, "acme", &["notes"]).await?;
    let parent = hand.scope(async || {
        let parent = values! { tenant_id: "acme" };
        db::table("parents").insert_get_id(parent, "id").await
    });
    let parent = parent.await?;

    let (deleted, meanwhile) = during_a_delete(&hand, &notes, &reached, async || {
        enter(&hand, "", "children", "tenant_id", false).await?;
        hand.scope(async || {
            let child = values! { tenant_id: "acme", parent_id: parent };
            db::table("children").insert(child).await.map(drop)
        })
        .await
    })
    .await;
    meanwhile?;
    deleted?;

    assert_eq!(before.ran(locks_the_gate), 2, "two runs");
    for table in ["notes", "parents", "children"] {
        assert_eq!(rows(&hand, table, "acme").await?, 0, "{table}");
    }
    Ok(())
}

/// 23. An ID beyond the range of an entry's integer column skips the column, where PostgreSQL
/// would fail the delete: `3000000000` against an `integer`. On SQLite each integer column holds
/// 64 bits, so the ID takes the column there.
#[laravel::test]
async fn an_id_beyond_the_range_of_an_integer_column_skips_it() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_range");
    let hand = migrated(&deployment).await?;
    let notes = process(&deployment, release().tenant_table("notes"));
    create(&notes, &["3000000000"]).await?;
    enter(&hand, "", "counts", "tenant_id", false).await?;
    write(&hand, "3000000000", &["notes"]).await?;
    count(&hand, 7).await?;
    let sqlite = deployment.server.is_none();
    if sqlite {
        count(&hand, 3_000_000_000).await?;
    }

    delete(&notes, "3000000000").await?;

    assert_eq!(rows(&hand, "notes", "3000000000").await?, 0);
    assert_eq!(counted(&hand, 7).await?, 1);
    if sqlite {
        assert_eq!(
            counted(&hand, 3_000_000_000).await?,
            0,
            "SQLite holds the ID"
        );
    }
    Ok(())
}

/// 24. A text ID never reaches the delete of an entry's integer column. MariaDB reads `'acme'` as
/// 0 there, so the delete would take the rows of the tenant `0`.
#[laravel::test]
async fn a_text_id_never_reaches_an_integer_column() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_text_id");
    let hand = migrated(&deployment).await?;
    let notes = process(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme", "7"]).await?;
    enter(&hand, "", "counts", "tenant_id", false).await?;
    count(&hand, 0).await?;
    count(&hand, 7).await?;

    let (deleted, statements, _) = delete_watched(&notes, "acme").await?;
    deleted?;
    assert_eq!(counted(&hand, 0).await?, 1);
    let reached = statements.iter().any(|sql| deletes_from("counts")(sql));
    assert!(!reached, "no delete of `counts` names a text ID");
    delete(&notes, "7").await?;
    assert_eq!(
        counted(&hand, 7).await?,
        0,
        "an integer ID takes the column"
    );
    Ok(())
}

/// The number types of each engine, as tables of entries and as tables of the release. Each has
/// the rows of the tenants `100` and `0`, and a float type also the row of `16777216`.
fn number_types(driver: Driver) -> &'static [(&'static str, &'static str, &'static str)] {
    match driver {
        Driver::Postgres => &[
            ("e_smallint", "o_smallint", "smallint"),
            ("e_integer", "o_integer", "integer"),
            ("e_bigint", "o_bigint", "bigint"),
            ("e_numeric", "o_numeric", "numeric"),
            ("e_decimal", "o_decimal", "numeric(20,0)"),
            ("e_real", "o_real", "real"),
            ("e_double", "o_double", "double precision"),
        ],
        Driver::MySql | Driver::MariaDb => &[
            ("e_tinyint", "o_tinyint", "tinyint"),
            ("e_smallint", "o_smallint", "smallint"),
            ("e_mediumint", "o_mediumint", "mediumint"),
            ("e_integer", "o_integer", "int"),
            ("e_unsigned", "o_unsigned", "int unsigned"),
            ("e_bigint", "o_bigint", "bigint"),
            ("e_decimal", "o_decimal", "decimal(20,0)"),
            ("e_real", "o_real", "float"),
            ("e_double", "o_double", "double"),
        ],
        Driver::Sqlite => &[
            ("e_integer", "o_integer", "integer"),
            ("e_numeric", "o_numeric", "numeric"),
            ("e_decimal", "o_decimal", "decimal(20,0)"),
            ("e_double", "o_double", "real"),
        ],
    }
}

/// Runs `sql`, made of the names and types of `number_types` and of numbers, and gives a count.
async fn sql(hand: &Application, sql: String) -> laravel::Result<i64> {
    hand.scope(async || {
        let connection = db::default_connection()?;
        if sql.starts_with("SELECT") {
            let count = connection.query(AssertSqlSafe(sql)).scalar::<i64>().await?;
            return Ok(count.unwrap_or_default());
        }
        connection
            .query(AssertSqlSafe(sql))
            .statement()
            .await
            .map(|_| 0)
    })
    .await
}

/// 23. A number column takes only an ID that is a whole number as the engine writes it, in the
/// column's range: no sign but `-`, no leading zero, and for a float type, no larger than the
/// float holds exactly. So the delete of `0100` or of `acme` keeps the rows of `100` and of `0`,
/// and the delete of `16777217` keeps the row of `16777216` that a float holds for it. Each type
/// of each engine, as an entry and as a table of the release.
#[laravel::test]
async fn a_number_column_takes_only_a_whole_number_in_its_range() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_numbers");
    let hand = migrated(&deployment).await?;
    let driver = hand.scope(async || Ok::<_, laravel::Error>(db::default_connection()?.driver()));
    let types = number_types(driver.await?);
    let mut names = release().tenant_table("notes");
    for &(entry, own, type_name) in types {
        for table in [entry, own] {
            sql(
                &hand,
                format!("CREATE TABLE {table} (tenant_id {type_name})"),
            )
            .await?;
            let values = if type_name.contains("real") || type_name.contains("float") {
                "(100), (0), (16777216)"
            } else {
                "(100), (0)"
            };
            sql(
                &hand,
                format!("INSERT INTO {table} (tenant_id) VALUES {values}"),
            )
            .await?;
        }
        enter(&hand, "", entry, "tenant_id", false).await?;
        names = names.tenant_table(own);
    }
    let process = process(&deployment, names);
    create(&process, &["100", "0100", "acme", "16777217", "40000"]).await?;
    let rows_of = async |table: &str, value: u32| {
        sql(
            &hand,
            format!("SELECT COUNT(*) FROM {table} WHERE tenant_id = {value}"),
        )
        .await
    };

    for id in ["0100", "acme", "16777217", "40000", "100"] {
        delete(&process, id)
            .await
            .map_err(|error| failed(format!("{id}: {error:#}")))?;
        for &(entry, own, type_name) in types {
            for table in [entry, own] {
                let left = i64::from(id != "100");
                assert_eq!(
                    rows_of(table, 100).await?,
                    left,
                    "{table} {type_name} after {id}"
                );
                assert_eq!(
                    rows_of(table, 0).await?,
                    1,
                    "{table} {type_name} after {id}"
                );
                if type_name.contains("real") || type_name.contains("float") {
                    assert_eq!(
                        rows_of(table, 16_777_216).await?,
                        1,
                        "{table} {type_name} after {id}"
                    );
                }
            }
        }
    }
    Ok(())
}

/// 23. In an entry's `decimal(20,0)` column, the delete of `01000` keeps the row of the tenant
/// `1000`, and the delete of `acme` keeps the row of the tenant `0`, which MariaDB reads `'acme'`
/// as.
#[laravel::test]
async fn a_decimal_column_keeps_the_rows_of_another_tenant() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_decimal");
    let hand = migrated(&deployment).await?;
    let create_amounts = "CREATE TABLE amounts (tenant_id decimal(20,0), body varchar(50))";
    sql(&hand, create_amounts.to_owned()).await?;
    let notes = process(&deployment, release().tenant_table("notes"));
    create(&notes, &["1000", "01000", "acme"]).await?;
    let rows = "INSERT INTO amounts (tenant_id, body) VALUES (1000, 'x'), (0, 'x')";
    sql(&hand, rows.to_owned()).await?;
    enter(&hand, "", "amounts", "tenant_id", false).await?;

    delete(&notes, "01000").await?;
    delete(&notes, "acme").await?;

    let of = async |tenant: &str| {
        sql(
            &hand,
            format!("SELECT COUNT(*) FROM amounts WHERE tenant_id = {tenant}"),
        )
        .await
    };
    assert_eq!(
        of("1000").await?,
        1,
        "the delete of `01000` took the row of `1000`"
    );
    assert_eq!(
        of("0").await?,
        1,
        "the delete of `acme` took the row of `0`"
    );
    Ok(())
}

/// 25. On MySQL and MariaDB, the delete of an entry names the index that starts with its column.
#[laravel::test]
async fn on_mysql_and_mariadb_the_delete_of_an_entry_names_its_index() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_index");
    let on_innodb = deployment
        .server
        .as_deref()
        .is_some_and(|url| url.starts_with("mysql") || url.starts_with("mariadb"));
    if !on_innodb {
        return Ok(());
    }
    let hand = migrated(&deployment).await?;
    let notes = process(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme"]).await?;
    enter(&hand, "", "newt", "tenant_id", false).await?;
    write(&hand, "acme", &["newt"]).await?;

    let (deleted, statements, _) = delete_watched(&notes, "acme").await?;
    deleted?;

    let newt = &statements[at(&statements, deletes_from("newt"))];
    assert!(
        newt.contains("force index (`newt_tenant_id_index`)"),
        "{newt}"
    );
    assert_eq!(rows(&hand, "newt", "acme").await?, 0);
    Ok(())
}

/// 26. A row that its writer committed before the late read, in a table that the writer's process
/// first recorded during the delete, goes: at READ COMMITTED and REPEATABLE READ of the writer, on
/// PostgreSQL, MySQL, and MariaDB.
#[laravel::test]
async fn a_row_of_a_table_first_recorded_during_the_delete_goes_at_each_level()
-> laravel::Result<()> {
    for (deployment, level, on_postgres, on_innodb) in [
        (
            Deployment::new("tables_writer_rc"),
            "READ COMMITTED",
            "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL READ COMMITTED",
            "SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED",
        ),
        (
            Deployment::new("tables_writer_rr"),
            "REPEATABLE READ",
            "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            "SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ",
        ),
    ] {
        let Some(server) = deployment.server.clone() else {
            return Ok(());
        };
        let hand = migrated(&deployment).await?;
        let (notes, reached, _) =
            waiting_at_the_notes(&deployment, release().tenant_table("notes"));
        create(&notes, &["acme"]).await?;
        write(&hand, "acme", &["notes"]).await?;
        let at_the_level = if server.starts_with("postgres") {
            on_postgres
        } else {
            on_innodb
        };
        let names = release().tenant_table("notes").tenant_table("newt");
        let writer = process_with(&deployment, names, Before::watching(), Some(at_the_level));

        let (deleted, meanwhile) = during_a_delete(&hand, &notes, &reached, async || {
            writer
                .scope(async || {
                    db::transaction(async |_| {
                        let row = values! { tenant_id: "acme", body: "late" };
                        db::table("newt").insert(row).await.map(drop)
                    })
                    .await
                })
                .await
        })
        .await;
        meanwhile?;
        deleted?;

        assert_eq!(list(&hand).await?, [":notes.tenant_id", ":newt.tenant_id"]);
        assert_eq!(rows(&hand, "newt", "acme").await?, 0, "{level}");
    }
    Ok(())
}

/// 26. A delete that joins a transaction that read before an entry's record still finds the entry
/// at the late read. On MySQL and MariaDB, that transaction's plain reads see the list as it was at
/// the first read, at REPEATABLE READ. The late read runs on a connection of its own, outside the
/// transaction, and so sees the latest commit.
#[laravel::test]
async fn a_delete_in_a_transaction_that_read_before_finds_an_entry_recorded_since()
-> laravel::Result<()> {
    let deployment = Deployment::new("tables_read_before");
    if deployment.server.is_none() {
        return Ok(());
    }
    let hand = migrated(&deployment).await?;
    let (notes, reached, _) = waiting_at_the_notes(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme"]).await?;
    write(&hand, "acme", &["notes"]).await?;
    let names = release().tenant_table("notes").tenant_table("newt");
    let writer = process_with(&deployment, names, Before::watching(), None);

    let joined = Box::pin(notes.scope(async || {
        db::transaction(async |_| {
            db::table("tenants").count().await?;
            tenants::delete(tenant_id("acme")).await
        })
        .await
    }));
    let (deleted, meanwhile) = during(&hand, &reached, joined, async || {
        writer
            .scope(async || {
                let row = values! { tenant_id: "acme", body: "late" };
                db::table("newt").insert(row).await.map(drop)
            })
            .await
    })
    .await;
    deleted?;
    meanwhile?;

    assert_eq!(list(&hand).await?, [":notes.tenant_id", ":newt.tenant_id"]);
    assert_eq!(
        rows(&hand, "newt", "acme").await?,
        0,
        "the late read saw the list as it was at the transaction's first read"
    );
    Ok(())
}

/// 26. A record waits for no delete. Here a delete runs in a caller's transaction, at the
/// server's default level: REPEATABLE READ on MySQL and MariaDB. While that transaction is open, a
/// process of a new release boots and records its new entry at once.
#[laravel::test]
async fn a_record_waits_for_no_delete_in_a_callers_transaction() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_record_beside");
    if deployment.server.is_none() {
        return Ok(());
    }
    let hand = migrated(&deployment).await?;
    let notes = process(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme"]).await?;
    write(&hand, "acme", &["notes"]).await?;
    let names = release().tenant_table("notes").tenant_table("newt");
    let writer = process(&deployment, names);

    let deleted = Box::pin(notes.scope(async || {
        db::transaction(async |_| {
            db::table("tenants").count().await?;
            tenants::delete(tenant_id("acme")).await?;
            #[expect(
                clippy::disallowed_methods,
                reason = "the new process boots in a task of its own, outside the scope of `notes`"
            )]
            let boot = tokio::spawn(async move { writer.boot().await.map(|()| writer) });
            let booted = tokio::time::timeout(Duration::from_secs(10), boot).await;
            let booted = booted.map_err(|_| failed("the record waited for the delete"))?;
            booted.expect("a boot that ends")?;
            list(&hand).await
        })
        .await
    }));

    assert_eq!(deleted.await?, [":notes.tenant_id", ":newt.tenant_id"]);
    Ok(())
}

/// 27. A delete that knows no entry of a table with a foreign key to `tenants.id` fails on its
/// last statement, and every row stays.
#[laravel::test]
async fn a_delete_that_doesnt_know_a_table_with_a_key_to_the_tenants_fails() -> laravel::Result<()>
{
    let deployment = Deployment::new("tables_unknown_key");
    let hand = migrated(&deployment).await?;
    let notes = process(&deployment, release().tenant_table("notes"));
    create(&notes, &["acme"]).await?;
    write(&hand, "acme", &["notes"]).await?;
    hand.scope(async || {
        db::table("owned")
            .insert(values! { tenant_id: "acme" })
            .await
            .map(drop)
    })
    .await?;

    let error = delete(&notes, "acme")
        .await
        .expect_err("the key keeps the tenant");

    assert!(is_a_foreign_key_error(&error), "{error:#}");
    assert_eq!(rows(&hand, "owned", "acme").await?, 1);
    assert_eq!(rows(&hand, "notes", "acme").await?, 1);
    Ok(())
}
