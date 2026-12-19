//! Tests of what only a deployment runs. An application in a test never commits, has one
//! connection to each database, and keeps a tenant's database when it deletes the tenant. So each
//! test here has an application in the `production` environment, on databases of its own.

mod common;

use common::tenant_id;

use std::collections::BTreeSet;
use std::future::IntoFuture;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Deployment, Note, Project, Ticket, assert_stopped, quoted};
use laravel::config::database::ConnectionConfig;
#[expect(
    clippy::disallowed_types,
    reason = "the tests create and drop databases by hand, as a person does"
)]
use laravel::db::AssertSqlSafe;
use laravel::db::{self, Connection, Driver, col, values};
use laravel::event::Event;
use laravel::model::{create, model};
use laravel::prelude::*;
use laravel::testing::prelude::*;
use redhaven_tenantry::{
    Error, TenantEntered, TenantId, TenantryServiceProvider, by, central, id, migrate, run, scope,
    tenants,
};
use serde_json::json;
use tokio::sync::Notify;

impl Deployment {
    /// An application in which each tenant has a database of its own.
    fn with_databases(&self) -> Application {
        let provider = TenantryServiceProvider::new().tenant_database(common::tenant_migrations());

        self.configure()
            .with_providers(|providers| {
                providers.add(provider);
            })
            .create()
    }

    /// An application in which the tenants have no database of their own.
    fn without_databases(&self) -> Application {
        let provider = TenantryServiceProvider::new().identify(by::domain());

        self.configure()
            .with_providers(|providers| {
                providers.add(provider);
            })
            .create()
    }

    /// The databases of the test's tenants that hold something. A server has a database or not.
    /// A SQLite file stays, with tables or without them.
    async fn holding(&self) -> laravel::Result<BTreeSet<String>> {
        if let Some(server) = self.server() {
            let databases = self.databases(&server).await?;
            server.close().await;
            return Ok(databases);
        }
        let mut holding = BTreeSet::new();
        for file in std::fs::read_dir(self.directory())? {
            let file = file?.file_name().into_string().unwrap();
            let Some(database) = file.strip_suffix(".sqlite") else {
                continue;
            };
            if !database.starts_with(&self.prefix()) {
                continue;
            }
            let file = db::manager().connect(ConnectionConfig::new(self.url(database)))?;
            let tables =
                "SELECT count(*) FROM sqlite_master WHERE name NOT LIKE 'sqlite\\_%' ESCAPE '\\'";
            if file.query(tables).scalar::<i64>().await? != Some(0) {
                holding.insert(database.to_owned());
            }
            file.close().await;
        }

        Ok(holding)
    }

    /// Whether the database of tenant `id` still holds something.
    async fn left(&self, id: &TenantId) -> laravel::Result<bool> {
        let database = format!("{}{id}", self.prefix());

        Ok(self.holding().await?.contains(&database))
    }

    /// Locks the database of tenant `id`, as another process that migrates it or drops it does.
    /// Returns `None` when other work holds the lock.
    async fn hold(&self, id: &TenantId) -> laravel::Result<Option<Held>> {
        let database = format!("{}{id}", self.prefix());
        let Some(server) = self.server() else {
            let file = format!("{}/{database}.sqlite-tenantry", self.directory());
            let file = std::fs::File::create(file)?;
            return match file.try_lock() {
                Ok(()) => Ok(Some(Held::File(file))),
                Err(std::fs::TryLockError::WouldBlock) => Ok(None),
                Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
            };
        };
        if server.driver() != Driver::Postgres {
            let lock = db::query!(
                &server,
                "SELECT GET_LOCK(CONCAT('tenantry:', SHA1({database})), 0)"
            );
            let held = lock.scalar::<i64>().await? == Some(1);
            return Ok(held.then_some(Held::Session(server)));
        }

        // A lock of PostgreSQL belongs to one database, and Tenantry takes it in this one.
        server.close().await;
        let mut postgres = ConnectionConfig::new(self.url("postgres"));
        postgres.max_connections = 1;
        let postgres = db::manager().connect(postgres)?;
        let lock = db::query!(
            &postgres,
            "SELECT pg_try_advisory_lock(hashtextextended({database}, 8387231245791425145))"
        );
        let held = lock.scalar::<bool>().await? == Some(true);

        Ok(held.then_some(Held::Session(postgres)))
    }

    /// Drops the database of tenant `id`, as a person does by hand.
    async fn drop_by_hand(&self, id: &TenantId) -> laravel::Result<()> {
        let server = self
            .server()
            .expect("only a server keeps a table without its record");
        let drop = format!("{}{id}", self.prefix());
        let drop = format!("DROP DATABASE {}", quoted(&server, &drop));
        server.query(AssertSqlSafe(drop)).statement().await?;
        server.close().await;

        Ok(())
    }
}

/// The lock of another process on a tenant's database. It ends when its file or its session closes.
enum Held {
    File(std::fs::File),
    Session(Connection),
}

impl Held {
    async fn release(self) {
        match self {
            Self::File(file) => drop(file),
            Self::Session(session) => session.close().await,
        }
    }
}

/// A second set of connections to the database of tenant `id`, as another process of the
/// application has.
fn another_process(id: &str) -> laravel::Result<Connection> {
    let connection = db::manager().connection(&format!("tenant_{id}"))?;

    db::manager().connect(connection.configuration().clone())
}

async fn notes() -> laravel::Result<u64> {
    Note::query().count().await
}

/// Runs each piece of work at the same moment, each in a task of its own.
#[expect(
    clippy::disallowed_methods,
    reason = "each piece of work enters its tenant, or `central`, itself"
)]
async fn together<T, W>(work: impl IntoIterator<Item = W>) -> Vec<T>
where
    W: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let tasks: Vec<_> = work.into_iter().map(laravel::task::spawn).collect();
    let mut done = Vec::new();
    for task in tasks {
        done.push(task.await.expect("the work doesn't panic"));
    }

    done
}

#[laravel::test]
async fn delete_drops_the_database_and_a_new_tenant_starts_empty() -> laravel::Result<()> {
    let deployment = Deployment::new("drop");
    let test = async |_| {
        tenants::create().id(tenant_id("acme")).await?;
        run(tenant_id("acme"), || create!(Note { body: "old" })).await?;
        let other = another_process("acme")?;
        let read = || other.query("SELECT count(*) FROM notes").scalar::<i64>();
        assert_eq!(read().await?, Some(1));

        tenants::delete(tenant_id("acme")).await?;
        assert!(!deployment.left(&tenant_id("acme")).await?);
        assert!(db::manager().connection("tenant_acme").is_err());

        tenants::create().id(tenant_id("acme")).await?;
        assert_eq!(run(tenant_id("acme"), notes).await?, 0);
        // The server ended the other process's connection when it dropped the database, so the
        // first statement on it can fail. The next one gets a new connection.
        if read().await.is_err() {
            assert_eq!(read().await?, Some(0));
        }
        assert_eq!(read().await?, Some(0));
        other.close().await;
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

/// A run of acme that started before the delete of acme runs on. On SQLite, the delete keeps the
/// file, and the create of a new acme builds its tables in it. On a server, the create makes a
/// database with the same name. So each statement of the old run on the tenant's database fails,
/// in a `run` inside it too, and the new acme reads nothing of it. Its statement on the
/// application's database still runs.
#[laravel::test]
async fn a_run_that_started_before_a_delete_writes_nothing_in_the_new_tenant() -> laravel::Result<()>
{
    let deployment = Deployment::new("old_run");
    let test = async |_| {
        tenants::create().id(tenant_id("acme")).await?;
        let (started, has_started) = tokio::sync::oneshot::channel();
        let (go, goes) = tokio::sync::oneshot::channel::<()>();
        let old = redhaven_tenantry::spawn(run(tenant_id("acme"), async move || {
            started.send(()).unwrap();
            goes.await.unwrap();
            let note = create!(Note { body: "old acme" }).await.map(drop);
            let inner = run(tenant_id("acme"), || create!(Note { body: "inner" })).await;
            let user = db::connection("app")?
                .table("users")
                .insert(values! { name: "old acme" })
                .await;
            Ok::<_, laravel::Error>((note, inner.map(drop), user.map(drop)))
        }));
        has_started.await.unwrap();

        tenants::delete(tenant_id("acme")).await?;
        tenants::create().id(tenant_id("acme")).await?;
        go.send(()).unwrap();
        let (note, inner, user) = old.await.expect("the old run doesn't panic")?;

        assert_stopped!(Error::Deleted { .. }, [async { note }, async { inner }]);
        user?;
        assert_eq!(run(tenant_id("acme"), notes).await?, 0);
        run(tenant_id("acme"), || create!(Note { body: "new acme" })).await?;
        assert_eq!(run(tenant_id("acme"), notes).await?, 1);
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

redhaven_tenantry::tenant_migrations!(fn migrations_with_owners = "tests/migrations/owning");

/// On SQLite, a delete drops each table and view of the tenant's database, and the file stays:
/// another process still has it open. The database has a row that another row refers to, a view,
/// and a table whose name needs quotes.
#[laravel::test]
async fn delete_empties_a_database_with_references_a_view_and_a_quoted_name() -> laravel::Result<()>
{
    let deployment = Deployment::new("owning");
    let provider = TenantryServiceProvider::new().tenant_database(migrations_with_owners());
    let app = deployment
        .configure()
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    let test = async |_| {
        tenants::create().id(tenant_id("acme")).await?;
        assert!(deployment.left(&tenant_id("acme")).await?);

        tenants::delete(tenant_id("acme")).await?;
        assert!(!deployment.left(&tenant_id("acme")).await?);
        Ok(())
    };

    deployment.run(app, test).await
}

/// PostgreSQL cuts a name after 63 bytes, so a `DROP DATABASE` with a longer name drops the
/// database whose name is the cut one. A tenant whose name is too long gets no connection, so its
/// `delete` drops no database.
#[laravel::test]
async fn a_delete_never_drops_the_database_whose_name_the_server_cuts() -> laravel::Result<()> {
    let deployment = Deployment::new("cut");
    let test = async |_| {
        // A SQLite file has no such limit.
        let Some(server) = deployment.server() else {
            return Ok(());
        };
        let limit = match server.driver() {
            Driver::Postgres => 63,
            _ => 64,
        };
        server.close().await;
        let fits = tenant_id("a".repeat(limit - deployment.prefix().len()));
        tenants::create().id(&fits).await?;

        // `create` refuses this ID, so its row comes from outside Tenantry.
        let cut = tenant_id(format!("{fits}a"));
        let row = values! { id: cut.as_str(), data: &json!({}) };
        central(|| db::table("tenants").insert(row)).await?;
        let error = tenants::delete(&cut).await.unwrap_err();
        assert!(
            matches!(error.downcast_ref(), Some(Error::LongDatabaseName { .. })),
            "{error}"
        );
        assert!(deployment.left(&fits).await?);
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

#[laravel::test]
async fn changes_to_one_tenant_at_the_same_moment_all_stay() -> laravel::Result<()> {
    let deployment = Deployment::new("changes");
    let test = async |_| {
        tenants::create().id(tenant_id("acme")).await?;

        let changes = (0..12).map(|n| {
            tenants::update(tenant_id("acme"), move |data| {
                data[format!("change_{n}")] = json!(n);
            })
        });
        for changed in together(changes).await {
            changed?;
        }

        let acme = tenants::find_or_fail(tenant_id("acme")).await?;
        for n in 0..12 {
            assert_eq!(acme.get::<i64>(&format!("change_{n}")), Some(n), "{acme:?}");
        }
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

#[laravel::test]
async fn creates_and_deletes_of_one_tenant_at_the_same_moment_have_one_winner()
-> laravel::Result<()> {
    let deployment = Deployment::new("winner");
    let test = async |_| {
        let created =
            together((0..6).map(|_| tenants::create().id(tenant_id("twin")).into_future())).await;
        let (won, lost): (Vec<_>, Vec<_>) = created.into_iter().partition(Result::is_ok);
        assert_eq!(won.len(), 1);
        for lost in lost {
            assert_stopped!(Error::TenantExists { .. }, [async { lost }]);
        }
        assert_eq!(run(tenant_id("twin"), notes).await?, 0);

        let deleted = together((0..6).map(|_| tenants::delete(tenant_id("twin")))).await;
        let (won, lost): (Vec<_>, Vec<_>) = deleted.into_iter().partition(Result::is_ok);
        assert_eq!(won.len(), 1);
        for lost in lost {
            assert_stopped!(Error::UnknownTenant { .. }, [async { lost }]);
        }
        assert_eq!(tenants::find(tenant_id("twin")).await?, None);
        assert!(!deployment.left(&tenant_id("twin")).await?);
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

/// Runs `sql` on the PostgreSQL server of `url` from a connection of its own, as another process
/// does, and waits for it. A hook before a statement can't await, so the work has a thread of its
/// own.
fn in_another_process(url: &str, sql: &str) {
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let (client, connection) = tokio_postgres::connect(url, tokio_postgres::NoTls)
                    .await
                    .unwrap();
                let work = async move { client.batch_execute(sql).await.unwrap() };
                let ((), ended) = tokio::join!(work, connection);
                ended.unwrap();
            });
        });
    });
}

#[laravel::test]
async fn a_create_uses_the_database_that_another_process_creates_first() -> laravel::Result<()> {
    let deployment = Deployment::new("raced");
    let test = async |_| {
        // PostgreSQL has no `CREATE DATABASE IF NOT EXISTS`. So another process can create the
        // database between Tenantry's check and its statement.
        if db::default_connection()?.driver() != Driver::Postgres {
            return Ok(());
        }
        let url = deployment.server.clone().expect("PostgreSQL is a server");
        let raced = Arc::new(AtomicBool::new(false));
        db::manager().before_executing({
            let raced = Arc::clone(&raced);
            move |query| {
                if query.sql.starts_with("CREATE DATABASE") && !raced.swap(true, Ordering::SeqCst) {
                    in_another_process(&url, &query.sql);
                }
                Ok(())
            }
        });

        tenants::create().id(tenant_id("acme")).await?;
        assert!(raced.load(Ordering::SeqCst), "the create made no database");
        assert_eq!(run(tenant_id("acme"), notes).await?, 0);
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

#[laravel::test]
async fn a_create_that_the_server_refuses_returns_the_servers_error() -> laravel::Result<()> {
    let deployment = Deployment::new("refused");
    let test = async |_| {
        // SQLite creates its own file.
        if deployment.server.is_none() {
            return Ok(());
        }
        // The hook stops the statement, as a server that refuses it does.
        db::manager().before_executing(|query| {
            if query.sql.starts_with("CREATE DATABASE") {
                return Err(laravel::Error::msg("permission denied to create database"));
            }
            Ok(())
        });

        let refused = tenants::create().id(tenant_id("acme")).await.unwrap_err();
        assert_eq!(refused.to_string(), "permission denied to create database");
        assert_eq!(tenants::find(tenant_id("acme")).await?, None);
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

/// Another add commits the domain after this add checks that the domain is free, and before this
/// add inserts it.
#[laravel::test]
async fn an_add_domain_that_another_add_overtakes_says_that_the_domain_is_taken()
-> laravel::Result<()> {
    let deployment = Deployment::new("overtaken_domain");
    let test = async |_| {
        tenants::create().id(tenant_id("acme")).await?;
        tenants::create().id(tenant_id("globex")).await?;
        let (held, checked) = (Notify::new(), Arc::new(Notify::new()));
        db::listen({
            let checked = Arc::clone(&checked);
            move |query| {
                if query.sql.contains("exists") {
                    checked.notify_one();
                }
            }
        });

        // The other add holds its row until this add has checked.
        let other = central(|| {
            db::transaction(async |_| {
                let globex = values! { domain: "shared.test", tenant_id: "globex" };
                db::table("domains").insert(globex).await?;
                held.notify_one();
                checked.notified().await;
                Ok(())
            })
        });
        let this = async {
            held.notified().await;
            tenants::add_domain(tenant_id("acme"), "shared.test").await
        };
        let (other, added) = tokio::join!(other, this);
        other?;

        assert_stopped!(Error::DomainTaken { .. }, [async { added }]);
        Ok(())
    };

    deployment.run(deployment.without_databases(), test).await
}

/// On SQLite, the first write of a create locks the file. So creates at the same moment wait for
/// each other, and none fails.
#[laravel::test]
async fn creates_of_other_tenants_at_the_same_moment_all_succeed() -> laravel::Result<()> {
    let deployment = Deployment::new("crowd");
    let test = async |_| {
        let ids = ["acme", "globex", "hooli", "initech", "umbrella", "wonka"];
        let created =
            together(ids.map(|id| tenants::create().id(tenant_id(id)).into_future())).await;

        for created in created {
            created?;
        }
        assert_eq!(tenants::all().await?.len(), ids.len());
        Ok(())
    };

    deployment.run(deployment.without_databases(), test).await
}

/// Another create commits the tenant while this create waits for it. The insert of this create
/// waits for the other's row. On SQLite, the transaction of this create waits to begin.
#[laravel::test]
async fn a_create_that_another_create_overtakes_says_that_the_tenant_exists() -> laravel::Result<()>
{
    let deployment = Deployment::new("overtaken_tenant");
    let test = async |_| {
        let (held, waited) = (Notify::new(), Notify::new());

        // The other create holds its row until this create waits for it.
        let other = central(|| {
            db::transaction(async |_| {
                let twin = values! { id: "twin", data: &json!({}) };
                db::table("tenants").insert(twin).await?;
                held.notify_one();
                waited.notified().await;
                Ok(())
            })
        });
        let this = async {
            held.notified().await;
            let mut created = tenants::create().id(tenant_id("twin")).into_future();
            let early = tokio::time::timeout(Duration::from_millis(500), &mut created).await;
            assert!(
                early.is_err(),
                "the create didn't wait for the other create"
            );
            waited.notify_one();
            created.await
        };
        let (other, created) = tokio::join!(other, this);
        other?;

        assert_stopped!(Error::TenantExists { .. }, [async { created }]);
        Ok(())
    };

    deployment.run(deployment.without_databases(), test).await
}

/// The work as the tenant read its row before the delete, so its `migrate` doesn't read it again
/// until the lock. On SQLite, the lock reads the name of the file on the tenant's connection, and
/// the work of the deleted tenant can't send a statement there. On a server, the lock is on another
/// connection.
#[laravel::test]
async fn a_migrate_that_a_delete_overtakes_builds_no_database() -> laravel::Result<()> {
    let deployment = Deployment::new("overrun");
    let test = async |_| {
        tenants::create().id(tenant_id("acme")).await?;
        // A process without the tenant's connection reads the row to enter the tenant.
        db::manager().remove_connection("tenant_acme");
        let migrated = run(tenant_id("acme"), || async {
            tenants::delete(tenant_id("acme")).await?;
            migrate(tenant_id("acme")).await
        })
        .await;

        if deployment.server.is_some() {
            assert_stopped!(Error::UnknownTenant { .. }, [async { migrated }]);
        } else {
            assert_stopped!(Error::Deleted { .. }, [async { migrated }]);
        }
        assert!(!deployment.left(&tenant_id("acme")).await?);
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

/// Creates acme, and checks that a `migrate` of it, then a `delete`, wait while `other_process`
/// locks its database.
async fn wait_while(
    deployment: &Deployment,
    other_process: impl AsyncFn(&TenantId) -> laravel::Result<Option<Held>>,
) -> laravel::Result<()> {
    let acme = tenant_id("acme");
    tenants::create().id(acme.clone()).await?;
    let waits = async |work: &mut (dyn Future<Output = laravel::Result<()>> + Unpin)| {
        let held = other_process(&acme).await?.expect("no work holds acme");
        let early = tokio::time::timeout(Duration::from_millis(500), &mut *work).await;
        assert!(early.is_err(), "the work didn't wait for the lock");
        held.release().await;
        work.await
    };

    waits(&mut Box::pin(async {
        migrate(acme.clone()).await.map(|_| ())
    }))
    .await?;
    waits(&mut Box::pin(tenants::delete(acme.clone()))).await?;
    assert!(!deployment.left(&acme).await?);
    Ok(())
}

#[laravel::test]
async fn a_migrate_and_a_delete_wait_for_another_process_that_holds_the_database()
-> laravel::Result<()> {
    let deployment = Deployment::new("held");
    let test = async |_| wait_while(&deployment, async |id| deployment.hold(id).await).await;

    deployment.run(deployment.with_databases(), test).await
}

/// Whether the listener of a migrate of acme migrated globex.
static MIGRATED_GLOBEX: AtomicBool = AtomicBool::new(false);

/// A listener of a migrate that migrates another tenant runs before the lock on its own tenant's
/// database. Two processes whose listeners migrate each other's tenant then never wait for each
/// other.
#[laravel::test]
async fn a_listener_that_waits_for_another_tenant_holds_no_lock() -> laravel::Result<()> {
    let deployment = Deployment::new("listener");
    let provider = TenantryServiceProvider::new().tenant_database(common::tenant_migrations());
    let app = deployment
        .configure()
        .with_events(|events, _| {
            events.listen(async |event: Event<TenantEntered>| {
                if event.id == "acme" {
                    migrate(tenant_id("globex")).await?;
                    MIGRATED_GLOBEX.store(true, Ordering::SeqCst);
                }
                Ok(())
            });
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    let test = async |_| {
        let (acme, globex) = (tenant_id("acme"), tenant_id("globex"));
        tenants::create().id(globex.clone()).await?;
        tenants::create().id(acme.clone()).await?;
        MIGRATED_GLOBEX.store(false, Ordering::SeqCst);

        let other_process = deployment
            .hold(&globex)
            .await?
            .expect("no work holds globex");
        let mut migrated = Box::pin(migrate(acme.clone()));
        let early = tokio::time::timeout(Duration::from_millis(500), &mut migrated).await;
        assert!(early.is_err(), "the listener didn't wait for globex");
        let acme_lock = deployment.hold(&acme).await?;
        assert!(
            acme_lock.is_some(),
            "the migrate of acme held its lock while its listener waited for globex"
        );
        if let Some(acme_lock) = acme_lock {
            acme_lock.release().await;
        }
        other_process.release().await;

        assert_eq!(migrated.await?, 0);
        assert!(MIGRATED_GLOBEX.load(Ordering::SeqCst));
        Ok(())
    };

    deployment.run(app, test).await
}

/// How many sessions the server has on the database of tenant `id`.
async fn sessions(deployment: &Deployment, id: &str) -> laravel::Result<Option<i64>> {
    let Some(server) = deployment.server() else {
        return Ok(None);
    };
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
    let sessions = sessions.scalar::<i64>().await?;
    server.close().await;

    Ok(sessions)
}

#[laravel::test]
#[ignore = "it waits for up to two minutes"]
async fn an_unused_connection_to_a_tenants_database_closes() -> laravel::Result<()> {
    let deployment = Deployment::new("idle");
    let test = async |_| {
        tenants::create().id(tenant_id("acme")).await?;
        run(tenant_id("acme"), notes).await?;
        // A SQLite file has no sessions to count.
        let Some(open) = sessions(&deployment, "acme").await? else {
            return Ok(());
        };
        assert_ne!(open, 0);

        // SQLx looks for unused connections once in each 60 seconds. So a connection closes 60 to
        // 120 seconds after its last use.
        let used = Instant::now();
        while sessions(&deployment, "acme").await? != Some(0) {
            assert!(used.elapsed() < Duration::from_secs(130), "it stays open");
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        assert!(used.elapsed() >= Duration::from_secs(55), "it closed early");
        assert_eq!(run(tenant_id("acme"), notes).await?, 0);
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

/// The tenants' databases share the application's account, which opens each of them. A statement
/// that moves acme's connection to globex's database fails, so acme's next queries read acme's
/// rows. The rows commit, so another connection would see them.
#[laravel::test]
async fn a_statement_that_moves_a_tenants_connection_to_another_database_fails()
-> laravel::Result<()> {
    let deployment = Deployment::new("moved");
    let test = async |_| {
        for id in ["acme", "globex"] {
            tenants::create().id(tenant_id(id)).await?;
            run(tenant_id(id), || create!(Note { body: id })).await?;
        }
        let globex = format!("{}globex", deployment.prefix());
        let (moves, reads_globex) = match db::connection("app")?.driver() {
            Driver::MySql | Driver::MariaDb => (
                format!("USE `{globex}`"),
                format!("SELECT body FROM `{globex}`.notes"),
            ),
            Driver::Sqlite => (
                format!(
                    "ATTACH DATABASE '{}/{globex}.sqlite' AS globex",
                    deployment.directory()
                ),
                "SELECT body FROM globex.notes".to_owned(),
            ),
            Driver::Postgres => return Ok(()),
        };
        let sent = |sql: &String| {
            let sql = AssertSqlSafe(sql.clone());
            async move { db::default_connection()?.query(sql).unprepared().await }
        };
        let bodies = || Note::query().pluck(Note::body);

        assert_stopped!(
            Error::MovesConnection { .. },
            [run(tenant_id("acme"), || sent(&moves))]
        );
        assert_eq!(run(tenant_id("acme"), bodies).await?, ["acme"]);
        // On MySQL and MariaDB, the name of globex's database still reaches it, as the README
        // says. On SQLite, acme's connection has no database of globex.
        let read = run(tenant_id("acme"), async || {
            db::default_connection()?
                .query(AssertSqlSafe(reads_globex.clone()))
                .select_as::<String>()
                .await
        });
        match db::connection("app")?.driver() {
            Driver::Sqlite => assert!(read.await.is_err()),
            _ => assert_eq!(read.await?, ["globex"]),
        }
        assert_eq!(run(tenant_id("globex"), bodies).await?, ["globex"]);
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

/// Stops statements of the application before they reach the database, as a database that is
/// away does. It doesn't stop a commit, or a statement that the framework sends through `SQLx`.
#[derive(Default)]
struct Faults {
    sent: AtomicUsize,
    first: AtomicUsize,
    last: AtomicUsize,
    stopped: Mutex<Vec<String>>,
}

/// No statement stops.
const NONE: RangeInclusive<usize> = 0..=0;

/// The two ways that the database goes away at the statement with the number `at`: for that
/// statement only, and from that statement on.
fn outages(at: usize) -> [RangeInclusive<usize>; 2] {
    [at..=at, at..=usize::MAX]
}

impl Faults {
    fn install() -> Arc<Self> {
        let faults = Arc::new(Self::default());
        db::manager().before_executing({
            let faults = Arc::clone(&faults);
            move |query| faults.check(&query.sql)
        });
        db::manager().before_starting_transaction({
            let faults = Arc::clone(&faults);
            move |_, _| faults.check("BEGIN")
        });

        faults
    }

    fn check(&self, sql: &str) -> laravel::Result<()> {
        let sent = self.sent.fetch_add(1, Ordering::SeqCst) + 1;
        let stopped = self.first.load(Ordering::SeqCst)..=self.last.load(Ordering::SeqCst);
        if !stopped.contains(&sent) {
            return Ok(());
        }
        self.stopped.lock().unwrap().push(sql.to_owned());

        Err(laravel::Error::msg("the database is away"))
    }

    /// Runs `work` while the statements with the numbers `stopped` stop. Returns what the work
    /// returns, and how many statements it sent.
    async fn during<T>(
        &self,
        stopped: RangeInclusive<usize>,
        work: impl IntoFuture<Output = T>,
    ) -> (T, usize) {
        self.stopped.lock().unwrap().clear();
        self.sent.store(0, Ordering::SeqCst);
        self.first.store(*stopped.start(), Ordering::SeqCst);
        self.last.store(*stopped.end(), Ordering::SeqCst);
        let done = work.await;
        self.first.store(0, Ordering::SeqCst);
        self.last.store(0, Ordering::SeqCst);

        (done, self.sent.load(Ordering::SeqCst))
    }

    /// The first statement that the last outage stopped.
    fn stopped(&self) -> String {
        self.stopped
            .lock()
            .unwrap()
            .first()
            .cloned()
            .unwrap_or_default()
    }
}

/// Runs `check` once for each statement that `work` sends and each way that the database goes
/// away there. `check` gets an ID for a tenant of its own and the outage. Returns what each check
/// that fails says.
async fn each_outage(
    faults: &Faults,
    statements: usize,
    check: impl AsyncFn(TenantId, RangeInclusive<usize>) -> laravel::Result<()>,
) -> Vec<String> {
    let mut broken = Vec::new();
    for at in 1..=statements {
        for (rest, outage) in outages(at).into_iter().enumerate() {
            let id = tenant_id(format!("at{at}{}", ["", "on"][rest]));
            if let Err(error) = check(id.clone(), outage).await {
                broken.push(format!("{id}, stopped `{}`: {error}", faults.stopped()));
            }
            // An outage that a check doesn't end would stop the next check.
            faults.during(NONE, async {}).await;
        }
    }

    broken
}

/// MySQL and MariaDB commit each schema statement on its own. So an outage between a table and the
/// record of its migration leaves a table that the migration can't create again. The tenant's
/// migrations then fail until a person corrects the database.
fn left_a_table_without_its_record(faults: &Faults) -> laravel::Result<bool> {
    let driver = db::default_connection()?.driver();
    let commits_each_statement = matches!(driver, Driver::MySql | Driver::MariaDb);

    Ok(commits_each_statement && faults.stopped().starts_with("INSERT INTO migrations"))
}

/// Returns an error unless `holds`.
fn expect(holds: bool, otherwise: &str) -> laravel::Result<()> {
    if holds {
        return Ok(());
    }

    Err(laravel::Error::msg(otherwise.to_owned()))
}

#[laravel::test]
async fn a_create_that_loses_the_database_keeps_no_part_of_a_tenant() -> laravel::Result<()> {
    let deployment = Deployment::new("lost_create");
    let test = async |_| {
        let faults = Faults::install();
        let (created, statements) = faults
            .during(NONE, tenants::create().id(tenant_id("whole")))
            .await;
        created?;

        let check = async |id: TenantId, outage| {
            let (created, _) = faults.during(outage, tenants::create().id(&id)).await;

            if tenants::find(&id).await?.is_none() {
                expect(created.is_err(), "the create returned no error")?;
                let connection = db::manager().connection(&format!("tenant_{id}"));
                expect(connection.is_err(), "a connection stays")?;
                if left_a_table_without_its_record(&faults)? {
                    let again = tenants::create().id(&id).await;
                    expect(again.is_err(), "the half-built database is used")?;
                    deployment.drop_by_hand(&id).await?;
                }
                // The database is back, and the same create works.
                tenants::create().id(&id).await?;
            }
            expect(run(&id, notes).await? == 0, "the tenant has notes")?;
            tenants::delete(&id).await?;
            expect(!deployment.left(&id).await?, "the database stays")
        };
        let broken = each_outage(&faults, statements, check).await;

        assert!(broken.is_empty(), "{broken:#?}");
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

#[laravel::test]
async fn a_create_with_a_new_uuid_that_loses_the_database_drops_what_it_made() -> laravel::Result<()>
{
    let deployment = Deployment::new("lost_uuid");
    let test = async |_| {
        let faults = Faults::install();
        let (created, statements) = faults.during(NONE, tenants::create()).await;
        created?;

        let check = async |_, outage: RangeInclusive<usize>| {
            let back = outage.end() == outage.start();
            let before = deployment.holding().await?;
            let (created, _) = faults.during(outage, tenants::create()).await;

            if let Ok(tenant) = created {
                tenants::delete(&tenant.id).await?;
            }
            expect(tenants::all().await?.len() == 1, "a tenant stays")?;
            // A database that stays away can't drop a database.
            if back {
                expect(deployment.holding().await? == before, "a database stays")?;
            }
            Ok(())
        };
        let broken = each_outage(&faults, statements, check).await;

        assert!(broken.is_empty(), "{broken:#?}");
        // The databases of the outages that stayed don't stop a new tenant.
        let tenant = tenants::create().await?;
        assert_eq!(run(&tenant.id, notes).await?, 0);
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

#[laravel::test]
async fn a_delete_that_loses_the_database_leaves_no_data_for_a_new_tenant() -> laravel::Result<()> {
    let deployment = Deployment::new("lost_delete");
    let test = async |_| {
        let faults = Faults::install();
        tenants::create().id(tenant_id("whole")).await?;
        let (deleted, statements) = faults
            .during(NONE, tenants::delete(tenant_id("whole")))
            .await;
        deleted?;

        let check = async |id: TenantId, outage| {
            tenants::create().id(&id).await?;
            run(&id, || create!(Note { body: "old" })).await?;

            let (deleted, _) = faults.during(outage, tenants::delete(&id)).await;

            // A tenant that stays is whole, and a second delete removes it.
            if tenants::find(&id).await?.is_some() {
                expect(deleted.is_err(), "the delete returned no error")?;
                tenants::delete(&id).await?;
            }
            expect(!deployment.left(&id).await?, "the database stays")?;
            tenants::create().id(&id).await?;
            expect(
                run(&id, notes).await? == 0,
                "the new tenant has the old notes",
            )?;
            tenants::delete(&id).await
        };
        let broken = each_outage(&faults, statements, check).await;

        assert!(broken.is_empty(), "{broken:#?}");
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

/// How many tickets and replies the tables hold, of every tenant.
async fn every_ticket() -> laravel::Result<[u64; 2]> {
    central(|| async {
        Ok([
            Ticket::query().count().await?,
            db::table("replies").count().await?,
        ])
    })
    .await
}

#[laravel::test]
async fn a_delete_in_one_database_that_loses_the_database_keeps_each_row_or_none()
-> laravel::Result<()> {
    let deployment = Deployment::new("lost_rows");
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .tenant_model::<Ticket>()
        .tenant_table("replies");
    let app = deployment
        .configure()
        .with_migrations(common::ticket_migrations())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    let test = async |_| {
        let faults = Faults::install();
        let write = async |id: &TenantId| {
            tenants::create().id(id).await?;
            run(id, common::write_ticket).await
        };
        write(&tenant_id("whole")).await?;
        let (deleted, statements) = faults
            .during(NONE, tenants::delete(tenant_id("whole")))
            .await;
        deleted?;

        let check = async |id: TenantId, outage| {
            write(&id).await?;
            let (deleted, _) = faults.during(outage, tenants::delete(&id)).await;

            // A tenant that stays keeps each row, and a second delete removes them.
            if tenants::find(&id).await?.is_some() {
                expect(deleted.is_err(), "the delete returned no error")?;
                expect(every_ticket().await? == [1, 1], "the tenant lost rows")?;
                tenants::delete(&id).await?;
            }
            expect(every_ticket().await? == [0, 0], "rows of the tenant stay")?;
            tenants::create().id(&id).await?;
            tenants::delete(&id).await
        };
        let broken = each_outage(&faults, statements, check).await;

        assert!(broken.is_empty(), "{broken:#?}");
        Ok(())
    };

    deployment.run(app, test).await
}

impl Deployment {
    /// An application in one database, with tickets and their replies as tenant tables. On
    /// MariaDB, its connection has `innodb_snapshot_isolation` on, as MariaDB 11.6.2 and later
    /// have it by default. Then a transaction that read a row without a lock fails with error 1020
    /// when a statement of it meets a row that changed after that read.
    fn with_tickets(&self) -> Application {
        let mariadb = self
            .server
            .as_ref()
            .is_some_and(|url| url.starts_with("mariadb:"));
        let provider = TenantryServiceProvider::new()
            .identify(by::domain())
            .tenant_model::<Ticket>()
            .tenant_table("replies");

        self.configure()
            .with_migrations(common::ticket_migrations())
            .with_config(move |config, _| {
                // CI turns the setting off on the server, for the framework's `refresh_database`.
                if mariadb {
                    let app = config.database.connections.get_mut("app").unwrap();
                    *app = app
                        .clone()
                        .initialize("SET SESSION innodb_snapshot_isolation = ON");
                }
            })
            .with_providers(|providers| {
                providers.add(provider);
            })
            .create()
    }
}

/// Work as acme that started before the delete changes acme's ticket after the delete's
/// transaction begins, and before the transaction deletes the tickets. Other work holds acme's
/// reply until then, so the delete waits at the replies.
#[laravel::test]
async fn a_delete_removes_the_rows_that_work_changes_while_the_delete_runs() -> laravel::Result<()>
{
    let deployment = Deployment::new("changed_rows");
    let test = async |_| {
        // SQLite has no row locks. The other work would lock the file, and the delete would wait
        // for it before its transaction.
        if deployment.server.is_none() {
            return Ok(());
        }
        let acme = tenant_id("acme");
        tenants::create().id(&acme).await?;
        run(&acme, common::write_ticket).await?;
        let (held, deleting, changed) = (Notify::new(), Arc::new(Notify::new()), Notify::new());
        db::manager().before_executing({
            let deleting = Arc::clone(&deleting);
            move |query| {
                if query.sql.starts_with("delete") && query.sql.contains("replies") {
                    deleting.notify_one();
                }
                Ok(())
            }
        });

        // The other work holds acme's reply until the work as acme has changed the ticket.
        let other = central(|| {
            db::transaction(async |_| {
                let reply = db::table("replies").filter(col("tenant_id").eq("acme"));
                let _: Vec<String> = reply.lock_for_update().pluck("body").await?;
                held.notify_one();
                changed.notified().await;
                Ok(())
            })
        });
        let work = run(&acme, || async {
            deleting.notified().await;
            let ticket = db::table("tickets").filter(scope(col("tenant_id")));
            ticket.update(values! { subject: "changed" }).await?;
            changed.notify_one();
            Ok(())
        });
        let delete = async {
            held.notified().await;
            tenants::delete(&acme).await
        };
        let (other, worked, deleted) = tokio::join!(other, work, delete);
        other?;
        worked?;
        deleted?;

        assert_eq!(every_ticket().await?, [0, 0]);
        assert!(tenants::find(&acme).await?.is_none());
        Ok(())
    };

    deployment.run(deployment.with_tickets(), test).await
}

/// In one database, no lock keeps the deletes of one tenant apart. A delete that another overtakes
/// waits for the other's rows, and then finds no tenant.
#[laravel::test]
async fn deletes_of_one_tenant_in_one_database_at_the_same_moment_have_one_winner()
-> laravel::Result<()> {
    let deployment = Deployment::new("one_database_winner");
    let test = async |_| {
        tenants::create().id(tenant_id("twin")).await?;
        run(tenant_id("twin"), common::write_ticket).await?;

        let deleted = together((0..6).map(|_| tenants::delete(tenant_id("twin")))).await;
        let (won, lost): (Vec<_>, Vec<_>) = deleted.into_iter().partition(Result::is_ok);
        assert_eq!(won.len(), 1);
        for lost in lost {
            assert_stopped!(Error::UnknownTenant { .. }, [async { lost }]);
        }
        assert_eq!(every_ticket().await?, [0, 0]);
        Ok(())
    };

    deployment.run(deployment.with_tickets(), test).await
}

/// A tenant model on a connection that isn't the application's.
#[redhaven_tenantry::tenant_model]
#[model(connection = "archive")]
struct Archived {
    id: i64,
    tenant_id: String,
    body: String,
}

#[laravel::test]
async fn a_delete_removes_the_rows_of_a_tenant_model_on_another_connection() -> laravel::Result<()>
{
    let deployment = Deployment::new("rows_elsewhere");
    let archive = format!("{}archive", deployment.prefix());
    let url = deployment.url(&archive);
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .tenant_model::<Archived>();
    let app = deployment
        .configure()
        .with_config(move |config, _| {
            let connection = ConnectionConfig::new(url.clone());
            config.database.add_connection("archive", connection);
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    let test = async |_| {
        if let Some(server) = deployment.server() {
            let create = format!("CREATE DATABASE {}", quoted(&server, &archive));
            server.query(AssertSqlSafe(create)).statement().await?;
            server.close().await;
        }
        db::connection("archive")?
            .schema()
            .create("archiveds", |table| {
                table.id();
                table.string("tenant_id");
                table.string("body");
            })
            .await?;
        for id in ["acme", "globex"].map(tenant_id) {
            tenants::create().id(&id).await?;
            run(&id, || create!(Archived { body: id.as_str() })).await?;
        }

        tenants::delete(tenant_id("acme")).await?;

        let left = central(|| Archived::query().pluck(Archived::body)).await?;
        assert_eq!(left, ["globex"]);
        Ok(())
    };

    deployment.run(app, test).await
}

redhaven_tenantry::tenant_migrations!(fn migrations_with_own_rows = "tests/migrations/own_rows");

/// A tenant model whose table only the tenants' databases have. It names no connection, so as a
/// tenant it reads the tenant's database.
#[redhaven_tenantry::tenant_model]
#[model]
struct OwnRow {
    id: i64,
    tenant_id: String,
    body: String,
}

/// Writes a row of `own_rows` in the tenant's database, with the tenant's ID as its body.
async fn write_own_row() -> laravel::Result<()> {
    let body: String = id()?;
    let row = values! { tenant_id: &body, body: &body };
    db::table("own_rows").insert(row).await?;
    Ok(())
}

async fn own_rows() -> laravel::Result<Vec<String>> {
    let ours = db::table("own_rows").filter(scope(col("tenant_id")));
    ours.pluck("body").await
}

/// Deletes one of two tenants whose tenant table `own_rows` only their own databases have.
async fn delete_beside_a_tenant_table_in_each_database(
    deployment: &Deployment,
    provider: TenantryServiceProvider,
) -> laravel::Result<()> {
    let app = deployment
        .configure()
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    let test = async |_| {
        let [acme, globex] = ["acme", "globex"].map(tenant_id);
        for id in [&acme, &globex] {
            tenants::create().id(id).await?;
            run(id, write_own_row).await?;
        }

        tenants::delete(&acme).await?;

        assert!(tenants::find(&acme).await?.is_none());
        assert!(!deployment.left(&acme).await?);
        assert!(deployment.left(&globex).await?);
        assert_eq!(run(&globex, own_rows).await?, ["globex"]);
        Ok(())
    };

    deployment.run(app, test).await
}

#[laravel::test]
async fn a_delete_drops_a_tenant_table_that_only_the_tenants_database_has() -> laravel::Result<()> {
    let deployment = Deployment::new("own_table");
    let provider = TenantryServiceProvider::new()
        .tenant_database(migrations_with_own_rows())
        .tenant_table("own_rows");

    delete_beside_a_tenant_table_in_each_database(&deployment, provider).await
}

#[laravel::test]
async fn a_delete_drops_the_table_of_a_tenant_model_without_a_connection() -> laravel::Result<()> {
    let deployment = Deployment::new("own_model");
    let provider = TenantryServiceProvider::new()
        .tenant_database(migrations_with_own_rows())
        .tenant_model::<OwnRow>();

    delete_beside_a_tenant_table_in_each_database(&deployment, provider).await
}

#[laravel::test]
async fn an_up_after_a_delete_that_failed_after_its_drop_keeps_the_tenant_down()
-> laravel::Result<()> {
    let deployment = Deployment::new("up_after_drop");
    let test = async |_| {
        let acme = tenant_id("acme");
        tenants::create().id(&acme).await?;
        // The central database goes away after the drop, so the rows of the tenant stay.
        let away = Arc::new(AtomicBool::new(true));
        db::manager().before_executing({
            let away = Arc::clone(&away);
            move |query| {
                let removes = query
                    .sql
                    .trim_start()
                    .to_ascii_uppercase()
                    .starts_with("DELETE");
                if removes && away.load(Ordering::SeqCst) {
                    return Err(laravel::Error::msg("the database is away"));
                }
                Ok(())
            }
        });

        let deleted = tenants::delete(&acme).await;
        away.store(false, Ordering::SeqCst);
        assert!(deleted.is_err());
        assert!(!deployment.left(&acme).await?);
        assert!(tenants::find_or_fail(&acme).await?.down);

        assert_stopped!(Error::Unmigrated { .. }, [tenants::up(&acme)]);
        assert!(tenants::find_or_fail(&acme).await?.down);
        tenants::delete(&acme).await?;
        assert!(tenants::find(&acme).await?.is_none());
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

#[laravel::test]
async fn an_add_domain_that_loses_the_database_leaves_the_domain_free() -> laravel::Result<()> {
    let deployment = Deployment::new("lost_domain");
    let test = async |_| {
        let faults = Faults::install();
        tenants::create().id(tenant_id("whole")).await?;
        let (added, statements) = faults
            .during(NONE, tenants::add_domain(tenant_id("whole"), "whole.test"))
            .await;
        added?;

        let check = async |id: TenantId, outage| {
            tenants::create().id(&id).await?;
            let domain = format!("{id}.test");

            let (added, _) = faults
                .during(outage, tenants::add_domain(&id, &domain))
                .await;

            // A domain that the database didn't add isn't taken, and a second add adds it.
            if tenants::for_domain(&domain).await?.is_none() {
                let Err(error) = added else {
                    return expect(false, "the add returned no error");
                };
                let taken = matches!(error.downcast_ref(), Some(Error::DomainTaken { .. }));
                expect(!taken, "the add says that the domain is taken")?;
                tenants::add_domain(&id, &domain).await?;
            }
            Ok(())
        };
        let broken = each_outage(&faults, statements, check).await;

        assert!(broken.is_empty(), "{broken:#?}");
        Ok(())
    };

    deployment.run(deployment.without_databases(), test).await
}

#[laravel::test]
async fn a_migrate_that_loses_the_database_finishes_on_the_next_run() -> laravel::Result<()> {
    let deployment = Deployment::new("lost_migrate");
    let test = async |app: Application| {
        let faults = Faults::install();
        // A tenant that is in the `tenants` table, and whose database isn't built.
        let unbuilt = async |id: &TenantId| {
            let tenant = values! { id: id.as_str(), data: &json!({}) };
            central(|| db::table("tenants").insert(tenant)).await
        };
        unbuilt(&tenant_id("whole")).await?;
        let (migrated, statements) = faults.during(NONE, migrate(tenant_id("whole"))).await;
        assert_eq!(migrated?, 1);

        let check = async |id: TenantId, outage| {
            unbuilt(&id).await?;

            let command = format!("tenants:migrate {id}");
            faults.during(outage, app.command(&command)).await;

            if left_a_table_without_its_record(&faults)? {
                expect(migrate(&id).await.is_err(), "the migration ran again")?;
                deployment.drop_by_hand(&id).await?;
            }
            migrate(&id).await?;
            expect(migrate(&id).await? == 0, "a migration is still pending")?;
            expect(run(&id, notes).await? == 0, "the tenant has notes")?;
            tenants::delete(&id).await
        };
        let broken = each_outage(&faults, statements, check).await;

        assert!(broken.is_empty(), "{broken:#?}");
        Ok(())
    };

    deployment.run(deployment.with_databases(), test).await
}

/// `TENANTRY_LOAD_SECONDS`: how long a load test sends requests. A run of hours finds what a
/// short run can't.
fn load_time() -> Duration {
    let seconds = std::env::var("TENANTRY_LOAD_SECONDS").ok();

    Duration::from_secs(
        seconds
            .and_then(|seconds| seconds.parse().ok())
            .unwrap_or(2),
    )
}

const TENANTS: u64 = 6;
const WORKERS: u64 = 16;

/// Sends requests for each tenant at the same moment, and checks that each answer is the
/// tenant's own. Returns how many records each tenant made.
#[expect(clippy::cast_possible_truncation, reason = "`TENANTS` is 6")]
async fn load(app: &Application) -> Vec<u64> {
    let end = Instant::now() + load_time();
    let workers = (0..WORKERS).map(|worker| {
        let app = app.clone();
        async move {
            let mut made = vec![0; TENANTS as usize];
            let mut round = worker;
            while Instant::now() < end {
                round += 1;
                let tenant = round % TENANTS + 1;
                let records = format!("http://t{tenant}.example.com/api/records");

                let stored = app.post(&records).await;
                assert_eq!(stored.text(), tenant.to_string(), "{}", stored.status());
                made[tenant as usize - 1] += 1;
                let read = app.get(&records).await;
                assert_eq!(read.text(), format!("{tenant} 0"), "{}", read.status());
                let central = app.get("http://app.test/api/whoami").await;
                assert_eq!(central.text(), "central", "{}", central.status());
            }
            made
        }
    });

    let mut made = vec![0; TENANTS as usize];
    for worker in together(workers).await {
        for (tenant, records) in worker.into_iter().enumerate() {
            made[tenant] += records;
        }
    }
    println!("{} records in {:?}", made.iter().sum::<u64>(), load_time());
    made
}

async fn whoami() -> String {
    id().unwrap_or_else(|_| "central".to_owned())
}

/// Writes a note with the tenant's ID, in work that the request spawns.
async fn store_note() -> laravel::Result<String> {
    let note = redhaven_tenantry::spawn(async {
        create!(Note {
            body: id::<String>()?
        })
        .await
    });

    Ok(note
        .await
        .map_err(|error| laravel::Error::msg(error.to_string()))??
        .body)
}

/// Returns the tenant's ID, and how many notes in its database aren't its own.
async fn foreign_notes() -> laravel::Result<String> {
    let own: String = id()?;
    let foreign = Note::query().filter(Note::body.ne(&own)).count().await?;

    Ok(format!("{own} {foreign}"))
}

#[laravel::test]
async fn requests_for_many_tenants_at_the_same_moment_stay_in_their_own_database()
-> laravel::Result<()> {
    let deployment = Deployment::new("load_databases");
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .tenant_database(common::tenant_migrations());
    let app = deployment
        .configure()
        .with_providers(|providers| {
            providers.add(provider);
        })
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.get("/whoami", whoami);
                route.get("/records", foreign_notes);
                route.post("/records", store_note);
            });
        })
        .create();
    let test = async |app: Application| {
        for tenant in 1..=TENANTS {
            let domain = format!("t{tenant}.example.com");
            tenants::create().id(tenant).domain(domain).await?;
        }

        // Other tenants come and go during the load.
        #[expect(
            clippy::disallowed_methods,
            reason = "the task creates and deletes tenants, which is central work"
        )]
        let churn = laravel::task::spawn({
            let app = app.clone();
            async move {
                let end = Instant::now() + load_time();
                let mut gone = Vec::new();
                while Instant::now() < end {
                    let domain = format!("churn{}.example.com", gone.len());
                    let records = format!("http://{domain}/api/records");
                    let tenant = tenants::create().domain(domain).await?;
                    app.post(&records)
                        .await
                        .assert_ok()
                        .assert_see(tenant.id.as_str());
                    tenants::delete(&tenant.id).await?;
                    app.get(&records).await.assert_not_found();
                    gone.push(tenant.id);
                }
                Ok::<_, laravel::Error>(gone)
            }
        });
        let made = load(&app).await;
        let gone = churn.await.expect("the churn doesn't panic")?;

        for (tenant, made) in (1..=TENANTS).zip(made) {
            let bodies = run(tenant, || Note::query().pluck(Note::body)).await?;
            assert_eq!(bodies.len() as u64, made, "tenant {tenant}");
            assert!(bodies.iter().all(|body| *body == tenant.to_string()));
        }
        assert_eq!(tenants::all().await?.len() as u64, TENANTS);
        // The server has a database for each tenant that stays, and no other. A SQLite file stays.
        if let Some(server) = deployment.server() {
            assert_eq!(deployment.databases(&server).await?.len() as u64, TENANTS);
            server.close().await;
        } else {
            for id in gone {
                assert!(!deployment.left(&id).await?);
            }
        }
        Ok(())
    };

    deployment.run(app, test).await
}

/// Writes a project with the tenant's ID as its name. The model's hook sets its `tenant_id`.
async fn store_project() -> laravel::Result<String> {
    let project = create!(Project {
        user_id: 1,
        name: id::<String>()?
    });

    Ok(project.await?.name)
}

/// Returns the tenant's ID, and how many projects that it reads aren't its own.
async fn foreign_projects() -> laravel::Result<String> {
    let own: String = id()?;
    let ours = Project::query().filter(scope(Project::tenant_id));
    let foreign = ours.filter(Project::name.ne(&own)).count().await?;

    Ok(format!("{own} {foreign}"))
}

#[laravel::test]
async fn requests_for_many_tenants_at_the_same_moment_stay_in_their_own_rows() -> laravel::Result<()>
{
    let deployment = Deployment::new("load_rows");
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .tenant_table("projects");
    let app = deployment
        .configure()
        .with_providers(|providers| {
            providers.add(provider);
        })
        .with_routing(|routing, _| {
            routing.api(|route| {
                route.get("/whoami", whoami);
                route.get("/records", foreign_projects);
                route.post("/records", store_project);
            });
        })
        .create();
    let test = async |app: Application| {
        for tenant in 1..=TENANTS {
            let domain = format!("t{tenant}.example.com");
            tenants::create().id(tenant).domain(domain).await?;
        }

        let made = load(&app).await;

        let projects = central(|| Project::query().get()).await?;
        assert_eq!(projects.len() as u64, made.iter().sum::<u64>());
        for project in projects {
            assert_eq!(project.name, project.tenant_id.to_string());
        }
        Ok(())
    };

    deployment.run(app, test).await
}
