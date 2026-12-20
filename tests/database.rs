mod common;

use common::tenant_id;

use std::future::IntoFuture;

use common::{Note, Ticket, assert_stopped, statements, with_databases as create};
use laravel::config::database::ConnectionConfig;
#[expect(
    clippy::disallowed_types,
    reason = "a test names the application's database by hand"
)]
use laravel::db::AssertSqlSafe;
use laravel::db::{self, Driver, col, values};
use laravel::model::{HasMany, create, model, update};
use laravel::queue::{IntoMiddleware, Queueable, job};
use laravel::storage;
use laravel::testing::prelude::*;
use redhaven_tenantry::{
    Error, TenantCondition, TenantId, TenantMigrations, TenantModel, TenantryServiceProvider,
    central, in_tenant, migrate, run, scope, tenants,
};

async fn bodies() -> laravel::Result<Vec<String>> {
    Note::query().order_by(Note::id).pluck(Note::body).await
}

#[laravel::test(app = create)]
async fn migrate_runs_the_pending_migrations_of_a_tenant(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    assert_eq!(migrate(tenant_id("acme")).await?, 0);

    // Only a tenant in the `tenants` table gets a database.
    assert_stopped!(Error::UnknownTenant { .. }, [migrate(tenant_id("globex"))]);
    assert!(db::manager().connection("tenant_globex").is_err());

    assert_eq!(run(tenant_id("acme"), bodies).await?, [""; 0]);
    assert!(run(tenant_id("globex"), bodies).await.is_err());
    assert!(bodies().await.is_err());
    Ok(())
}

#[laravel::test(app = create)]
async fn work_as_a_tenant_migrates_only_a_tenant_that_exists(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    // A process that didn't create the tenant reads its row when work enters it.
    db::manager().remove_connection("tenant_acme");

    assert_stopped!(
        Error::UnknownTenant { .. },
        [run(tenant_id("acme"), || migrate(tenant_id("globex")))]
    );
    assert!(db::manager().connection("tenant_globex").is_err());
    Ok(())
}

#[laravel::test(app = create)]
async fn work_reads_the_row_of_its_tenant_once_to_reach_its_database(
    _app: Application,
) -> laravel::Result<()> {
    let connection =
        || async { Ok::<_, laravel::Error>(db::default_connection()?.name().to_owned()) };
    tenants::create().id(tenant_id("acme")).await?;
    // A process that didn't create the tenant has no connection to its database.
    db::manager().remove_connection("tenant_acme");

    assert_eq!(run(tenant_id("acme"), connection).await?, "tenant_acme");
    let statements = statements();
    assert_eq!(run(tenant_id("acme"), connection).await?, "tenant_acme");
    // The connection stays, so the second work sends nothing to the central database.
    assert_eq!(*statements.lock().unwrap(), [""; 0]);
    Ok(())
}

#[laravel::test(app = create)]
async fn a_second_create_keeps_the_connection_of_the_first(
    _app: Application,
) -> laravel::Result<()> {
    let (one, two) = tokio::join!(
        tenants::create().id(tenant_id("twin")).into_future(),
        tenants::create().id(tenant_id("twin")).into_future()
    );

    let stopped: Vec<_> = [one, two].into_iter().filter_map(Result::err).collect();
    assert_eq!(stopped.len(), 1);
    assert!(matches!(
        stopped[0].downcast_ref(),
        Some(Error::TenantExists { .. })
    ));
    assert_eq!(run(tenant_id("twin"), bodies).await?, [""; 0]);
    Ok(())
}

/// In a test, a delete keeps the tenant's database, and the create of a new acme uses its tables.
/// A run of the old acme that started before the delete fails at its next statement there, so the
/// new acme reads nothing of it. The old acme's rows are written by hand, as a seeder does, with the
/// generation that the migration of the gates gives a tenant of an earlier version.
#[laravel::test(app = create)]
async fn a_run_of_a_tenant_written_by_hand_that_started_before_its_delete_writes_nothing(
    _app: Application,
) -> laravel::Result<()> {
    storage::fake("local")?;
    storage::fake("public")?;
    let generation = "01jf3k5f0v8xg1m7c9q2r4t6yw";
    let earlier = values! { id: "acme", data: &serde_json::json!({}), generation: generation };
    central(|| db::table("tenants").insert(earlier)).await?;
    let gate = values! { id: "acme", generation: generation };
    central(|| db::table("tenant_gates").insert(gate)).await?;
    migrate(tenant_id("acme")).await?;
    let (started, has_started) = tokio::sync::oneshot::channel();
    let (go, goes) = tokio::sync::oneshot::channel::<()>();
    let old = redhaven_tenantry::spawn(run(tenant_id("acme"), async move || {
        started.send(()).unwrap();
        goes.await.unwrap();
        create!(Note { body: "old acme" }).await
    }));
    has_started.await.unwrap();

    tenants::delete(tenant_id("acme")).await?;
    tenants::create().id(tenant_id("acme")).await?;
    go.send(()).unwrap();

    assert_stopped!(Error::Deleted { .. }, [async { old.await.unwrap() }]);
    assert_eq!(run(tenant_id("acme"), bodies).await?, [""; 0]);
    Ok(())
}

#[laravel::test(app = create)]
async fn each_tenant_reads_and_writes_its_own_database(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    tenants::create().id(42).await?;

    run(tenant_id("acme"), || create!(Note { body: "Buy anvils" })).await?;
    run(42, || {
        create!(Note {
            body: "Sell anvils"
        })
    })
    .await?;
    run(tenant_id("acme"), || {
        create!(Note {
            body: "Paint tunnel"
        })
    })
    .await?;

    assert_eq!(
        run(tenant_id("acme"), bodies).await?,
        ["Buy anvils", "Paint tunnel"]
    );
    assert_eq!(run(42, bodies).await?, ["Sell anvils"]);
    // The closure builds the query as the tenant, so the query uses the tenant's database.
    assert_eq!(run(tenant_id("acme"), || Note::query().count()).await?, 2);
    assert_eq!(run(42, || db::table("notes").count()).await?, 1);
    let (acme, other) = tokio::join!(run(tenant_id("acme"), bodies), run(42, bodies));
    assert_eq!((acme?.len(), other?.len()), (2, 1));
    Ok(())
}

/// The tickets, through a tenant model without a connection.
#[redhaven_tenantry::tenant_model]
#[model(table = "tickets")]
struct Unnamed {
    id: i64,
    tenant_id: String,
    subject: String,
}

/// An application with a database for each tenant, and with the tenant tables `tickets` and
/// `replies` in its own database. A reply refers to its ticket, so the provider names the tickets
/// first.
fn with_both_modes() -> Application {
    both_modes(common::tenant_migrations())
}

fn both_modes(tenant_migrations: TenantMigrations) -> Application {
    let provider = TenantryServiceProvider::new()
        .tenant_database(tenant_migrations)
        .tenant_model::<Unnamed>()
        .tenant_model::<Ticket>()
        .tenant_table("replies");
    common::configure()
        .with_migrations(common::ticket_migrations())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// The current tenant's replies, on the application's connection.
async fn replies() -> laravel::Result<Vec<String>> {
    let replies = db::connection("app")?.table("replies");
    replies.filter(scope(col("tenant_id"))).pluck("body").await
}

#[laravel::test(app = with_both_modes)]
async fn a_tenant_model_on_the_applications_connection_works_beside_the_tenants_database(
    _app: Application,
) -> laravel::Result<()> {
    storage::fake("local")?;
    storage::fake("public")?;
    for id in ["acme", "globex"].map(tenant_id) {
        tenants::create().id(&id).await?;
        let write = async || {
            create!(Note { body: id.as_str() }).await?;
            common::write_ticket().await
        };
        run(&id, write).await?;
    }

    // The note is in the tenant's database, and the ticket and the reply are in the application's.
    let read = async || {
        let tickets = Ticket::ours().pluck(Ticket::subject).await?;
        Ok::<_, laravel::Error>((bodies().await?, tickets, replies().await?))
    };
    let acme = || vec!["acme".to_owned()];
    assert_eq!(
        run(tenant_id("acme"), read).await?,
        (acme(), acme(), acme())
    );
    let every = || {
        central(|| async {
            let tickets = Ticket::query().order_by(Ticket::id).pluck(Ticket::subject);
            let replies = db::table("replies").order_by("id").pluck("body");
            Ok::<_, laravel::Error>((tickets.await?, replies.await?))
        })
    };
    let both = ["acme", "globex"].map(str::to_owned).to_vec();
    assert_eq!(every().await?, (both.clone(), both));

    tenants::delete(tenant_id("acme")).await?;
    let globex = vec!["globex".to_owned()];
    assert_eq!(every().await?, (globex.clone(), globex));

    // Work as the deleted tenant still reaches the application's database. The foreign key to
    // `tenants.id` refuses its ticket.
    let late = run(tenant_id("acme"), common::write_ticket).await;
    assert!(db::is_foreign_key_violation(&late.unwrap_err()));
    Ok(())
}

#[laravel::test(app = with_both_modes)]
async fn a_query_without_a_connection_reads_the_tenants_database(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    run(tenant_id("acme"), common::write_ticket).await?;

    // Inside a tenant, the default connection is the tenant's database, which has no such table.
    // The guard passes each query, and the database's error names the tenant's connection.
    let unnamed = run(tenant_id("acme"), || Unnamed::ours().count()).await;
    let replies = || db::table("replies").filter(scope(col("tenant_id"))).count();
    let table = run(tenant_id("acme"), replies).await;
    for read in [unnamed, table] {
        let error = read.expect_err("the tenant's database has the table");
        assert!(error.downcast_ref::<Error>().is_none(), "{error}");
        assert!(error.to_string().contains("tenant_acme"), "{error}");
    }
    assert_eq!(central(|| Unnamed::query().count()).await?, 1);

    // An ID that no tenant has gets no connection. The application's connection still works.
    let read =
        async || Ok::<_, laravel::Error>((bodies().await.is_err(), Ticket::ours().count().await?));
    assert_eq!(run(tenant_id("initech"), read).await?, (true, 0));
    Ok(())
}

redhaven_tenantry::tenant_migrations!(fn same_names = "tests/migrations/same_names");

/// The application of `with_both_modes`, whose tenant databases have a `replies` table, with the
/// name of a tenant table, and a `projects` table, with the name of the table of the tenant model
/// `Project`, which the provider doesn't name.
fn with_tenant_table_names_in_each_database() -> Application {
    both_modes(same_names())
}

/// The name of the default connection's database, or `None` on SQLite.
async fn database_name() -> laravel::Result<Option<String>> {
    let connection = db::default_connection()?;
    let name = match connection.driver() {
        Driver::Postgres => "SELECT current_database()::text",
        Driver::MySql | Driver::MariaDb => "SELECT CAST(DATABASE() AS CHAR)",
        Driver::Sqlite => return Ok(None),
    };
    connection.query(name).scalar().await
}

/// The guard knows a tenant table by its name, on each connection. So it checks a table of the
/// tenant's database with that name as the tenant table.
#[laravel::test(app = with_tenant_table_names_in_each_database)]
async fn a_table_of_a_tenants_database_with_a_tenant_tables_name_is_checked_as_one(
    _app: Application,
) -> laravel::Result<()> {
    storage::fake("local")?;
    storage::fake("public")?;
    // The tables stay in the tenant's database after the test, so no other test has the ID.
    let hooli = || tenant_id("hooli");
    tenants::create().id(hooli()).await?;
    run(hooli(), common::write_ticket).await?;

    assert_stopped!(
        Error::Unscoped {
            condition: TenantCondition::Missing,
            ..
        },
        [run(hooli(), || db::table("replies").count())]
    );
    assert_stopped!(
        Error::UnnamedTenantModel {
            model: "Project",
            ..
        },
        [run(hooli(), || db::table("projects").count())]
    );

    // On MySQL and MariaDB, the tenant's connection reaches the application's database by its
    // name. Only the application's `replies` has a `tenant_id`. The test's writes don't commit, so
    // the tenant's connection reads no row of them.
    let connection = run(hooli(), async || db::default_connection()).await?;
    if let Some(database) = database_name().await?
        && matches!(connection.driver(), Driver::MySql | Driver::MariaDb)
    {
        let shared = format!("{database}.replies");
        let read = || {
            connection
                .table(shared.as_str())
                .pluck::<String>("tenant_id")
        };
        assert_eq!(central(read).await?, [""; 0]);
        assert_stopped!(Error::Unscoped { .. }, [run(hooli(), read)]);
    }

    // `delete` deletes the rows of the tenant tables on the application's connection.
    tenants::delete(hooli()).await?;
    assert_eq!(central(|| db::table("replies").count()).await?, 0);
    Ok(())
}

/// An application whose tenants get the application's own database from `tenant_connection`,
/// with the tenant table `replies`.
fn with_the_applications_database_for_each_tenant() -> Application {
    let provider = TenantryServiceProvider::new()
        .tenant_database(common::tenant_migrations())
        .tenant_connection(|_| {
            db::manager()
                .configuration("app")
                .expect("the application's connection")
        })
        .tenant_table("replies");
    common::configure()
        .with_migrations(common::ticket_migrations())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// The name of a tenant's connection doesn't say which database it reaches. So the guard checks a
/// tenant table on a tenant's connection too.
#[laravel::test(app = with_the_applications_database_for_each_tenant)]
async fn a_tenants_connection_to_the_applications_database_is_checked(
    _app: Application,
) -> laravel::Result<()> {
    // `create` would run the tenant migrations in the application's database.
    let id = tenant_id("hooli");
    let row = values! { id: id.as_str(), data: &serde_json::json!({}) };
    central(|| db::table("tenants").insert(row)).await?;

    let connection = async || Ok::<_, laravel::Error>(db::default_connection()?.name().to_owned());
    assert_eq!(run(&id, connection).await?, "tenant_hooli");
    assert_eq!(run(&id, database_name).await?, database_name().await?);
    assert_stopped!(
        Error::Unscoped { .. },
        [run(&id, || db::table("replies").count())]
    );
    Ok(())
}

/// The pool keeps a tenant's connection for the tenant's later work. So a statement that moves it
/// to another database fails wherever it runs: `use` on MySQL and MariaDB, and `attach` on SQLite.
/// The application's connection is the application's own, so the statement passes there, in a
/// tenant's work too.
#[laravel::test(app = create)]
async fn a_statement_that_moves_a_connection_fails_only_on_a_tenants_connection(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    let (moves, back) = match db::default_connection()?.driver() {
        Driver::MySql | Driver::MariaDb => {
            let database = database_name()
                .await?
                .expect("the application has a database");
            (format!("/* its own */ USE `{database}`"), None)
        }
        Driver::Sqlite => (
            "ATTACH DATABASE ':memory:' AS scratch".to_owned(),
            Some("DETACH DATABASE scratch"),
        ),
        Driver::Postgres => return Ok(()),
    };
    let on = |connection: &'static str| {
        let sql = AssertSqlSafe(moves.clone());
        async move { db::connection(connection)?.query(sql).unprepared().await }
    };

    assert_stopped!(
        Error::MovesConnection { .. },
        [
            run(tenant_id("acme"), || on("tenant_acme")),
            central(|| on("tenant_acme")),
        ]
    );
    let outside = on("tenant_acme").await.unwrap_err();
    assert!(
        matches!(
            outside.downcast_ref(),
            Some(Error::MovesConnection { connection, .. }) if connection == "tenant_acme"
        ),
        "{outside}"
    );
    run(tenant_id("acme"), || on("app")).await?;
    if let Some(back) = back {
        db::connection("app")?.query(back).unprepared().await?;
    }
    assert_eq!(run(tenant_id("acme"), bodies).await?, [""; 0]);
    Ok(())
}

#[laravel::test(app = create)]
#[expect(
    clippy::disallowed_methods,
    reason = "the test checks what a task without `redhaven_tenantry::spawn` keeps"
)]
async fn the_default_connection_follows_the_tenant(_app: Application) -> laravel::Result<()> {
    let connection =
        || async { Ok::<_, laravel::Error>(db::default_connection()?.name().to_owned()) };

    for id in ["acme", "42", "007"] {
        tenants::create().id(tenant_id(id)).await?;
    }

    assert_eq!(connection().await?, "app");
    run(tenant_id("acme"), || async {
        assert_eq!(connection().await?, "tenant_acme");
        assert_eq!(run(42, connection).await?, "tenant_42");
        assert_eq!(run(tenant_id("007"), connection).await?, "tenant_007");
        assert_eq!(central(connection).await?, "app");
        assert_eq!(laravel::task::spawn(connection()).await??, "tenant_acme");
        assert_eq!(connection().await?, "tenant_acme");
        Ok(())
    })
    .await
}

redhaven_tenantry::tenant_migrations!(fn member_migrations = "tests/migrations/members");

/// A member, in a tenant's database.
#[model]
struct Member {
    id: i64,
    name: String,
    #[has_many]
    documents: HasMany<Document>,
}

/// A member's document, in a tenant's database.
#[model]
struct Document {
    id: i64,
    member_id: i64,
    title: String,
}

/// An application in which each tenant's database has members and their documents. Its tenant
/// databases have a prefix of their own, so they stay apart from the databases of the other tests.
fn with_members() -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(member_migrations());
    common::configure()
        .with_env("TENANT_DATABASE_PREFIX", "members_")
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// The names of the current tenant's members, and the titles of their documents.
async fn members() -> laravel::Result<(Vec<String>, Vec<String>)> {
    let names = Member::query().order_by(Member::id).pluck(Member::name);
    let titles = Document::query()
        .order_by(Document::id)
        .pluck(Document::title);
    Ok((names.await?, titles.await?))
}

/// A model keeps the connection that read it. So in the `run` of another tenant, each statement
/// of a model of globex's database fails, and globex's database keeps its rows.
#[laravel::test(app = with_members)]
async fn a_model_of_a_tenants_database_stays_out_of_another_tenants_run(
    _app: Application,
) -> laravel::Result<()> {
    let (acme, globex) = (|| tenant_id("acme"), || tenant_id("globex"));
    for id in [acme(), globex()] {
        tenants::create().id(&id).await?;
        let write = async || {
            let member = create!(Member { name: id.as_str() }).await?;
            create!(Document {
                member_id: member.id,
                title: id.as_str()
            })
            .await
        };
        run(&id, write).await?;
    }
    let mut member = run(globex(), || Member::query().first_or_fail()).await?;

    let stopped = [
        run(acme(), async || update!(member { name: "moved" }).await).await,
        run(acme(), || member.clone().delete()).await,
        run(acme(), async || member.documents().get().await.map(drop)).await,
    ];
    for work in stopped {
        let error = work.expect_err("a statement of globex's model ran in acme");
        let Some(Error::OtherTenantDatabase { tenant, other, .. }) = error.downcast_ref() else {
            panic!("{error}");
        };
        assert_eq!((tenant.as_str(), other.as_str()), ("acme", "globex"));
    }
    let kept = |id: &str| (vec![id.to_owned()], vec![id.to_owned()]);
    assert_eq!(run(globex(), members).await?, kept("globex"));
    assert_eq!(run(acme(), members).await?, kept("acme"));

    // A `run` of globex inside acme's `run` uses the model's connection.
    let saved = async || update!(member { name: "renamed" }).await;
    run(acme(), || run(globex(), saved)).await?;
    assert_eq!(run(globex(), members).await?.0, ["renamed"]);
    Ok(())
}

/// On SQLite, `up` and `delete` read the database of their tenant through its connection. So
/// they work on it in `central`, and a tenant's `run` can bring up and delete another tenant.
#[laravel::test(app = create)]
async fn a_tenants_run_can_bring_up_and_delete_another_tenant(
    _app: Application,
) -> laravel::Result<()> {
    storage::fake("local")?;
    storage::fake("public")?;
    let (acme, globex) = (|| tenant_id("acme"), || tenant_id("globex"));
    tenants::create().id(acme()).await?;
    tenants::create().id(globex()).await?;

    let maintain = async || {
        tenants::down(globex()).await?;
        tenants::up(globex()).await?;
        tenants::delete(globex()).await
    };
    run(acme(), maintain).await?;
    assert_eq!(tenants::find(globex()).await?, None);
    Ok(())
}

#[laravel::test(app = create)]
async fn a_test_has_its_own_copy_of_each_tenants_database(
    _app: Application,
) -> laravel::Result<()> {
    let name = match db::default_connection()?.driver() {
        Driver::Postgres => "SELECT current_database()::text",
        Driver::MySql | Driver::MariaDb => "SELECT CAST(DATABASE() AS CHAR)",
        // Each connection to an in-memory database has a database of its own.
        Driver::Sqlite => return Ok(()),
    };
    let database = || async {
        db::default_connection()?
            .query(name)
            .scalar::<String>()
            .await
    };
    tenants::create().id(tenant_id("acme")).await?;

    // The framework gives each running test a numbered copy of the application's database.
    let central = database().await?.expect("the application has a database");
    let copy = central.rsplit('_').next().unwrap();
    let tenant = run(tenant_id("acme"), database).await?;
    assert_eq!(tenant, Some(format!("tenant_acme_unit_{copy}")));
    Ok(())
}

#[laravel::test(app = create)]
async fn a_database_name_that_the_server_cannot_hold_stops_the_create(
    _app: Application,
) -> laravel::Result<()> {
    // PostgreSQL holds a name of 63 bytes, and MySQL and MariaDB a name of 64 characters. A SQLite
    // file has no such limit.
    let (name, limit) = match db::default_connection()?.driver() {
        Driver::Postgres => ("SELECT current_database()::text", 63),
        Driver::MySql | Driver::MariaDb => ("SELECT CAST(DATABASE() AS CHAR)", 64),
        Driver::Sqlite => return Ok(()),
    };
    let database = || async {
        db::default_connection()?
            .query(name)
            .scalar::<String>()
            .await
    };
    tenants::create().id(tenant_id("a")).await?;
    let named = run(tenant_id("a"), database)
        .await?
        .expect("the tenant has a database");
    // The rest of a name is the prefix, and the part that numbers the test's copy.
    let rest = named.len() - 1;

    let longest = tenant_id("b".repeat(limit - rest));
    tenants::create().id(&longest).await?;
    assert_eq!(
        run(&longest, database).await?.map(|name| name.len()),
        Some(limit)
    );
    let long = tenant_id("c".repeat(limit - rest + 1));
    assert_stopped!(
        Error::LongDatabaseName { .. },
        [tenants::create().id(&long)]
    );
    assert_eq!(tenants::find(&long).await?, None);
    Ok(())
}

/// The queue's `database` connection, its failed jobs, its batches, and the workflow stores.
fn infrastructure_connections() -> Vec<Option<String>> {
    use laravel::config::queue::{ConnectionConfig, FailedJobs};
    use laravel::config::workflow::StoreConfig;

    let config = laravel::config();
    let Some(ConnectionConfig::Database(queue)) = config.queue.connections.get("database") else {
        panic!("the `database` queue connection is a database queue");
    };
    let FailedJobs::Database(failed) = &config.queue.failed else {
        panic!("failed jobs are in a database");
    };
    let mut connections = vec![
        queue.connection.clone(),
        failed.connection.clone(),
        config.queue.batches.connection.clone(),
    ];
    for store in config.workflow.stores.values() {
        if let StoreConfig::Database(store) = store {
            connections.push(store.connection.clone());
        }
    }
    connections
}

fn with_a_connection_for_failed_jobs() -> Application {
    common::configure()
        .with_env("DB_CONNECTION", "app")
        .with_env("DB_QUEUE_FAILED_CONNECTION", "audit")
        .with_providers(|providers| {
            providers
                .add(TenantryServiceProvider::new().tenant_database(common::tenant_migrations()));
        })
        .create()
}

#[laravel::test(app = with_a_connection_for_failed_jobs)]
fn jobs_and_workflow_runs_stay_in_the_central_database(_app: Application) {
    let connections = infrastructure_connections();

    assert!(connections.len() > 3, "{connections:?}");
    for (index, connection) in connections.iter().enumerate() {
        let expected = if index == 1 { "audit" } else { "app" };
        assert_eq!(connection.as_deref(), Some(expected), "{connections:?}");
    }
}

#[laravel::test(app = common::create)]
fn jobs_follow_the_default_connection_without_a_tenant_database(_app: Application) {
    assert!(infrastructure_connections().iter().all(Option::is_none));
}

/// Each tenant uses typed options for the application's own database, not a URL.
fn with_typed_options() -> Application {
    use laravel::config::database::{MySqlOptions, PostgresOptions, Source, SqliteOptions};

    let typed = |_: &redhaven_tenantry::Tenant| {
        let mut connection = db::manager()
            .configuration("app")
            .expect("the application's connection");
        let Source::Url(url) = connection.source.clone() else {
            return connection;
        };
        if let Some(file) = url.strip_prefix("sqlite:") {
            let file = file.split('?').next().unwrap_or_default();
            let file = file.strip_prefix("//").unwrap_or(file);
            connection.source = Source::Sqlite(match file {
                "" | ":memory:" => SqliteOptions::new().in_memory(true),
                file => SqliteOptions::new().filename(file),
            });
            return connection;
        }
        let server = url::Url::parse(&url).expect("a database URL");
        let host = server.host_str().expect("a host");
        let database = server.path().trim_start_matches('/');
        let password = server.password().unwrap_or_default();
        let mysql = |port| {
            MySqlOptions::new()
                .host(host)
                .port(server.port().unwrap_or(port))
                .username(server.username())
                .password(password)
                .database(database)
        };
        connection.source = match server.scheme() {
            "postgres" | "postgresql" => Source::Postgres(
                PostgresOptions::new()
                    .host(host)
                    .port(server.port().unwrap_or(5432))
                    .username(server.username())
                    .password(password)
                    .database(database),
            ),
            "mysql" => Source::MySql(mysql(3306)),
            _ => Source::MariaDb(mysql(3306)),
        };
        connection
    };
    common::with_provider(
        TenantryServiceProvider::new()
            .tenant_database(common::tenant_migrations())
            .tenant_connection(typed),
    )
}

#[laravel::test(app = with_typed_options)]
async fn a_tenant_whose_connection_isnt_a_url_uses_its_database_as_it_is(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    assert_eq!(migrate(tenant_id("acme")).await?, 0);

    run(tenant_id("acme"), || create!(Note { body: "Buy anvils" })).await?;
    assert_eq!(run(tenant_id("acme"), bodies).await?, ["Buy anvils"]);
    Ok(())
}

/// An application in the `production` environment, where a delete drops what the tenant's
/// database holds. Each database is a SQLite database in memory, with one connection.
fn in_memory_in_production() -> Application {
    let in_memory = || {
        let mut connection = ConnectionConfig::new("sqlite::memory:");
        connection.max_connections = 1;
        connection
    };
    let provider = TenantryServiceProvider::new()
        .tenant_database(common::tenant_migrations())
        .tenant_connection(move |_| in_memory());

    common::configure()
        .with_env("APP_ENV", "production")
        .with_config(move |config, _| {
            config.database.add_connection("app", in_memory());
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create()
}

#[laravel::test(app = in_memory_in_production)]
async fn a_delete_empties_a_database_in_memory_through_its_one_connection(
    app: Application,
) -> laravel::Result<()> {
    app.command("migrate --force").await.assert_successful();
    tenants::create().id(tenant_id("acme")).await?;
    run(tenant_id("acme"), || create!(Note { body: "old" })).await?;

    tenants::delete(tenant_id("acme")).await?;
    assert!(db::manager().connection("tenant_acme").is_err());

    tenants::create().id(tenant_id("acme")).await?;
    assert_eq!(run(tenant_id("acme"), bodies).await?, [""; 0]);
    Ok(())
}

/// A job that writes a note, as `tenant_id` when it has one.
#[derive(Queueable)]
struct WriteNote {
    tenant_id: Option<TenantId>,
}

#[job(tries = 1)]
impl WriteNote {
    fn middleware(&self) -> impl IntoMiddleware {
        self.tenant_id.clone().map(in_tenant)
    }

    async fn handle(self) -> laravel::Result<()> {
        create!(Note { body: "From a job" }).await?;
        Ok(())
    }
}

/// A job that runs at once, on the `sync` queue connection or by `dispatch_sync`, starts on the
/// application's database. So in a tenant, its statements on that connection fail, and the job
/// with `in_tenant` writes in the tenant's database.
#[laravel::test(app = create)]
async fn a_job_that_runs_at_once_in_a_tenant_reaches_the_tenants_database_only_with_in_tenant(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    let acme = || Some(tenant_id("acme"));

    run(tenant_id("acme"), || async {
        let lost = [
            laravel::queue::dispatch(WriteNote { tenant_id: None })
                .await
                .map(drop),
            laravel::queue::dispatch_sync(WriteNote { tenant_id: None }).await,
        ];
        for job in lost {
            let error = job.expect_err("the job runs on the application's database");
            let refused = error.downcast_ref::<Error>();
            assert!(
                matches!(refused, Some(Error::LostTenantDatabase { .. })),
                "{error}"
            );
        }
        laravel::queue::dispatch(WriteNote { tenant_id: acme() }).await?;
        laravel::queue::dispatch_sync(WriteNote { tenant_id: acme() }).await?;
        assert_eq!(bodies().await?, ["From a job", "From a job"]);
        Ok(())
    })
    .await
}
