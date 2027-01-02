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
use sha1::{Digest, Sha1};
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
            let name = mysql_lock_of(&database);
            let lock = db::query!(&server, "SELECT GET_LOCK({name}, 0)");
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

/// The name of the lock on a database of MySQL or MariaDB.
fn mysql_lock_of(database: &str) -> String {
    Sha1::digest(database)
        .iter()
        .fold("tenantry:".to_owned(), |name, byte| {
            format!("{name}{byte:02x}")
        })
}

/// Tenantry 0.17.1 let MySQL compute the name, and this one is from MySQL 8.4. Processes of two
/// versions run at once in a deploy. With two names, both could migrate one database at once.
#[test]
fn each_version_takes_the_same_lock_on_mysql() {
    assert_eq!(
        mysql_lock_of("tenantry_acme"),
        "tenantry:2a27a205b37e1a9704a8ec7a947d79d14d65026d"
    );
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
        let generation = "01jf3k5f0v8xg1m7c9q2r4t6yw";
        let row = values! { id: cut.as_str(), data: &json!({}), generation: generation };
        central(|| db::table("tenants").insert(row)).await?;
        let gate = values! { id: cut.as_str(), generation: generation };
        central(|| db::table("tenant_gates").insert(gate)).await?;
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
        self.with_tickets_that_run(Vec::new())
    }

    /// `with_tickets`, whose connections also run `initialize` as they open.
    fn with_tickets_that_run(&self, initialize: Vec<&'static str>) -> Application {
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
                let app = config.database.connections.get_mut("app").unwrap();
                // CI turns the setting off on the server, for the framework's `refresh_database`.
                if mariadb {
                    *app = app
                        .clone()
                        .initialize("SET SESSION innodb_snapshot_isolation = ON");
                }
                for statement in initialize {
                    *app = app.clone().initialize(statement);
                }
            })
            .with_providers(|providers| {
                providers.add(provider);
            })
            .create()
    }

    /// `with_tickets`, with the tables of notes of `tests/migrations/tickets` as tenant tables too,
    /// each with an index of one shape. Only MySQL and MariaDB have them.
    fn with_index_shapes(&self) -> Application {
        let provider = NOTES_WITH_AN_INDEX_OF_EACH_SHAPE.iter().fold(
            TenantryServiceProvider::new()
                .identify(by::domain())
                .tenant_model::<Ticket>()
                .tenant_table("replies"),
            |provider, (table, _)| provider.tenant_table(*table),
        );

        self.configure()
            .with_migrations(common::ticket_migrations())
            .with_providers(|providers| {
                providers.add(provider);
            })
            .create()
    }

    /// What makes a statement that waits for a lock fail after 2 seconds, on each server. A test
    /// that waits for no lock then fails fast when a statement waits.
    fn short_waits(&self) -> Vec<&'static str> {
        match self.server.as_deref().and_then(|url| url.split(':').next()) {
            Some("postgres") => vec!["SET lock_timeout = '2s'"],
            Some(_) => vec!["SET SESSION innodb_lock_wait_timeout = 2"],
            None => Vec::new(),
        }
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

/// A connection of its own to the application's database, as the work of another process has.
/// It runs what the application's connection runs as it opens.
fn other_work() -> laravel::Result<Connection> {
    let mut config = db::default_connection()?.configuration().clone();
    config.max_connections = 1;

    db::manager().connect(config)
}

/// The tenants `s`, `t`, `u`, `v`, and `zz`, each with the domain `<id>.test`, two tickets, and a
/// reply to each ticket. `t` has `rows` tickets. The IDs sort in that order, so in the index of
/// `tenant_id`, `s` and `u` are next to `t`, and `zz` is far from it.
async fn tenants_beside_t(rows: usize) -> laravel::Result<()> {
    for id in ["s", "t", "u", "v", "zz"] {
        let domain = format!("{id}.test");
        tenants::create().id(tenant_id(id)).domain(domain).await?;
    }
    central(|| async {
        for (id, count) in [("s", 2), ("t", rows), ("u", 2), ("v", 2), ("zz", 2)] {
            let subject = |n| format!("{id}{n}");
            let tickets = (0..count).map(|n| values! { tenant_id: id, subject: subject(n) });
            db::table("tickets")
                .insert(tickets.collect::<Vec<_>>())
                .await?;
        }
        let application = db::default_connection()?;
        let a_reply_to_each_ticket = "INSERT INTO replies (tenant_id, ticket_id, body) \
                                      SELECT tenant_id, id, subject FROM tickets";
        application
            .query(a_reply_to_each_ticket)
            .statement()
            .await?;
        let statistics = match application.driver() {
            Driver::Postgres => "ANALYZE tickets, replies",
            Driver::Sqlite => "ANALYZE",
            _ => "ANALYZE TABLE tickets, replies",
        };
        application.query(statistics).statement().await?;
        Ok(())
    })
    .await
}

/// How MySQL or MariaDB reads the table of a delete: `range` or `ref`, through the index `key`, or
/// `ALL`, a scan of the whole table.
#[derive(db::FromRow)]
struct Plan {
    r#type: String,
    key: Option<String>,
}

async fn plan_of(delete: &str) -> laravel::Result<Plan> {
    // MySQL 9 changed the JSON of a plan, and the format of a plain `EXPLAIN`.
    let explain = format!("EXPLAIN FORMAT=TRADITIONAL {delete}");
    let plan = central(|| async {
        let application = db::default_connection()?;
        application
            .query(AssertSqlSafe(explain))
            .select_as::<Plan>()
            .await
    });

    Ok(plan.await?.into_iter().next().expect("a plan"))
}

/// Notifies when a delete from `table` is about to run. A tenant's delete locks the tenant's row,
/// then deletes its rows of the tenant tables, then its domains.
fn at_the_delete_of(table: &'static str) -> Arc<Notify> {
    let reached = Arc::new(Notify::new());
    db::manager().before_executing({
        let reached = Arc::clone(&reached);
        move |query| {
            let sql = query.sql.to_lowercase();
            if sql.starts_with("delete") && sql.contains(table) {
                reached.notify_one();
            }
            Ok(())
        }
    });

    reached
}

/// Waits until `reached` notifies, for 10 seconds at most. A delete that fails before it
/// reaches the statement then fails the test, and doesn't hang it.
async fn reached(reached: &Notify) -> laravel::Result<()> {
    let waited = tokio::time::timeout(Duration::from_secs(10), reached.notified()).await;

    waited.map_err(|_| laravel::Error::msg("the delete didn't reach the statement"))
}

/// Locks the row of the domain `t.test`, as work of another process can. A delete of `t` then
/// waits at its delete of the domains, with the locks of its rows of the tenant tables.
async fn hold_the_domain_of_t(work: &Connection) -> laravel::Result<db::Transaction<'static>> {
    let mut held = work.begin().await?;
    let the_domain = "SELECT domain FROM domains WHERE domain = 't.test' FOR UPDATE";
    held.query(the_domain).statement().await?;

    Ok(held)
}

/// Inserts a ticket of `tenant` on `work`, and returns how long the insert took.
async fn insert_a_ticket(work: &Connection, tenant: &str) -> laravel::Result<Duration> {
    let started = Instant::now();
    let insert = db::query!(
        work,
        "INSERT INTO tickets (tenant_id, subject) VALUES ({tenant}, 'another')"
    );
    central(|| insert.statement()).await?;

    Ok(started.elapsed())
}

/// The connection of another process, open, so that a statement on it takes no time to connect.
async fn open_other_work() -> laravel::Result<Connection> {
    let work = other_work()?;
    work.query("SELECT 1").scalar::<i64>().await?;

    Ok(work)
}

/// While a delete of `t` holds the locks of its rows of the tenant tables, the tenants beside `t`
/// insert a ticket each. No insert waits. For 300 rows, the server would read the tables with a
/// scan, so the delete names the index of `tenant_id`. Where the binary log takes statements, the
/// delete runs at REPEATABLE READ and locks the gap before each entry of `t` in that index. A new
/// ticket of `s` goes into the gap before the first entry of `t`, so it waits, and gives up.
async fn inserts_beside_a_delete(
    deployment: &Deployment,
    rows: usize,
    plan: &str,
) -> laravel::Result<()> {
    let test = async |_| {
        // SQLite has no row locks. It runs one write at a time.
        let Some(_) = &deployment.server else {
            return Ok(());
        };
        tenants_beside_t(rows).await?;
        let statements = the_binary_log_takes_statements().await?;
        let driver = db::default_connection()?.driver();
        if matches!(driver, Driver::MySql | Driver::MariaDb) {
            for table in ["replies", "tickets"] {
                let delete = format!("DELETE FROM {table} WHERE tenant_id = 't'");
                let read = plan_of(&delete).await?.r#type;
                assert_eq!(read, plan, "the server reads `{table}` with another plan");
            }
        }
        let beside = ["s", "u", "zz"];
        let mut works = Vec::new();
        for _ in beside {
            let work = open_other_work().await?;
            give_up_after_a_second(&work).await?;
            works.push(work);
        }
        let at_the_domains = at_the_delete_of("domains");
        let holder = other_work()?;
        let held = hold_the_domain_of_t(&holder).await?;

        let inserts = async {
            reached(&at_the_domains).await?;
            let (s, u, zz) = tokio::join!(
                insert_a_ticket(&works[0], beside[0]),
                insert_a_ticket(&works[1], beside[1]),
                insert_a_ticket(&works[2], beside[2]),
            );
            held.commit().await?;
            Ok::<_, laravel::Error>([s, u, zz])
        };
        let (deleted, inserted) = tokio::join!(tenants::delete(tenant_id("t")), inserts);
        holder.close().await;
        for work in works {
            work.close().await;
        }

        for (tenant, took) in beside.iter().zip(inserted?) {
            let in_the_gap_before_t = statements && *tenant == "s";
            if in_the_gap_before_t {
                assert!(
                    took.as_ref().is_err_and(waited_for_a_lock),
                    "at REPEATABLE READ, the insert of a ticket of `s` waits: {took:?}"
                );
                continue;
            }
            let took = took.map_err(|error| format!("{error}"));
            assert!(
                took.as_ref()
                    .is_ok_and(|took| *took < Duration::from_millis(500)),
                "the insert of a ticket of `{tenant}` beside the delete of `t`, with {rows} rows, \
                 waited for the delete: {took:?}"
            );
        }
        deleted?;
        let left = central(|| async {
            let of = |id| Ticket::query().filter(Ticket::tenant_id.eq(id)).count();
            Ok::<_, laravel::Error>([of("t").await?, of("s").await?, of("zz").await?])
        });
        let of_s = if statements { 2 } else { 3 };
        assert_eq!(left.await?, [0, of_s, 3]);
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
}

#[laravel::test]
async fn an_insert_beside_the_delete_of_a_small_tenant_waits_for_no_lock() -> laravel::Result<()> {
    let deployment = Deployment::new("beside_small");
    inserts_beside_a_delete(&deployment, 3, "range").await
}

#[laravel::test]
async fn an_insert_beside_the_delete_of_a_large_tenant_waits_for_no_lock() -> laravel::Result<()> {
    let deployment = Deployment::new("beside_large");
    inserts_beside_a_delete(&deployment, 300, "ALL").await
}

/// Work of `s` locks a ticket of `s`, and then inserts a reply of `s` while a delete of `t` deletes
/// the tickets. Both commit. At REPEATABLE READ, a delete that scans the tables locks each reply
/// and waits for the locked ticket, so the two wait for each other, and MySQL and MariaDB stop
/// one of them with a deadlock.
async fn work_of_another_tenant_beside_a_delete(
    deployment: &Deployment,
    rows: usize,
) -> laravel::Result<()> {
    let test = async |_| {
        let Some(_) = &deployment.server else {
            return Ok(());
        };
        tenants_beside_t(rows).await?;
        let at_the_tickets = at_the_delete_of("tickets");
        let work = other_work()?;
        let mut held = work.begin().await?;
        let lock = "SELECT id FROM tickets WHERE tenant_id = 's' ORDER BY id LIMIT 1 FOR UPDATE";
        let ticket = central(|| held.query(lock).scalar::<i64>()).await?.unwrap();

        let other = async {
            reached(&at_the_tickets).await?;
            let reply = db::query!(
                &mut held,
                "INSERT INTO replies (tenant_id, ticket_id, body) VALUES ('s', {ticket}, 's')"
            );
            central(|| reply.statement()).await?;
            held.commit().await
        };
        let (deleted, committed) = tokio::join!(tenants::delete(tenant_id("t")), other);
        work.close().await;

        let committed = committed.map_err(|error| format!("{error}"));
        let deleted = deleted.map_err(|error| format!("{error}"));
        assert!(
            committed.is_ok() && deleted.is_ok(),
            "with {rows} rows of `t`, the work of `s`: {committed:?}, and the delete of `t`: \
             {deleted:?}"
        );
        let replies_of_s = central(|| {
            db::table("replies")
                .filter(col("tenant_id").eq("s"))
                .count()
        });
        assert_eq!(replies_of_s.await?, 3);
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
}

#[laravel::test]
async fn work_of_another_tenant_beside_the_delete_of_a_small_tenant_commits() -> laravel::Result<()>
{
    let deployment = Deployment::new("deadlock_small");
    work_of_another_tenant_beside_a_delete(&deployment, 3).await
}

#[laravel::test]
async fn work_of_another_tenant_beside_the_delete_of_a_large_tenant_commits() -> laravel::Result<()>
{
    let deployment = Deployment::new("deadlock_large");
    work_of_another_tenant_beside_a_delete(&deployment, 300).await
}

/// Work of `t` that started before the delete inserts a ticket of `t` while the delete runs. The
/// delete locked the row of `t` first, and the foreign key of `tickets` to `tenants.id` reads that
/// row. So the insert waits for the delete. Here the delete waits for a domain that other work
/// holds, and the insert gives up first, after 1 second. Without the lock first, the insert
/// would write a ticket of `t` after the delete of the tickets, and the foreign key would refuse
/// the delete of the row of `t`.
#[laravel::test]
async fn work_of_the_tenant_that_inserts_a_ticket_during_the_delete_waits_for_it()
-> laravel::Result<()> {
    let deployment = Deployment::new("straggler");
    let test = async |_| {
        let Some(_) = &deployment.server else {
            return Ok(());
        };
        tenants_beside_t(3).await?;
        let late = open_other_work().await?;
        give_up_after_a_second(&late).await?;
        let at_the_domains = at_the_delete_of("domains");
        let holder = other_work()?;
        let held = hold_the_domain_of_t(&holder).await?;

        let work_of_t = async {
            reached(&at_the_domains).await?;
            let inserted = insert_a_ticket(&late, "t").await;
            held.commit().await?;
            Ok::<_, laravel::Error>(inserted)
        };
        let (deleted, inserted) = tokio::join!(tenants::delete(tenant_id("t")), work_of_t);
        holder.close().await;
        late.close().await;

        let inserted = inserted?;
        assert!(
            inserted.as_ref().is_err_and(waited_for_a_lock),
            "the insert of a ticket of `t` during the delete: {inserted:?}"
        );
        deleted?;
        let of_t = central(|| Ticket::query().filter(Ticket::tenant_id.eq("t")).count());
        assert_eq!(of_t.await?, 0);
        assert!(tenants::find(tenant_id("t")).await?.is_none());
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
}

/// Makes each wait of `work` for a lock end after 1 second, before the delete's own waits end.
async fn give_up_after_a_second(work: &Connection) -> laravel::Result<()> {
    let shorter = match work.driver() {
        Driver::Postgres => "SET lock_timeout = '1s'",
        _ => "SET SESSION innodb_lock_wait_timeout = 1",
    };

    work.query(shorter).statement().await.map(drop)
}

/// Whether `error` is the end of a wait for a lock: error 1205 on MySQL and MariaDB, and
/// `lock_timeout` on PostgreSQL.
fn waited_for_a_lock(error: &laravel::Error) -> bool {
    let message = error.to_string().to_lowercase();

    message.contains("lock wait timeout") || message.contains("lock timeout")
}

/// Whether the binary log of the server takes statements, as the delete reads it. Then the
/// delete runs at REPEATABLE READ.
async fn the_binary_log_takes_statements() -> laravel::Result<bool> {
    let application = db::default_connection()?;
    if !matches!(application.driver(), Driver::MySql | Driver::MariaDb) {
        return Ok(false);
    }
    let takes = "SELECT CAST(@@SESSION.sql_log_bin AND @@GLOBAL.log_bin AND \
                 @@SESSION.binlog_format = 'STATEMENT' AS SIGNED)";

    Ok(central(|| application.query(takes).scalar::<i64>()).await? == Some(1))
}

/// Counts the runs of the delete's transaction: each run locks the tenant's gate first. It counts
/// the lock as it starts, so a run whose lock fails counts too.
fn runs_of_the_delete() -> Arc<AtomicUsize> {
    let runs = Arc::new(AtomicUsize::new(0));
    db::manager().before_executing({
        let runs = Arc::clone(&runs);
        move |query| {
            let sql = query.sql.to_lowercase();
            if sql.starts_with("select")
                && sql.contains("tenant_gates")
                && sql.contains("generation")
            {
                runs.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        }
    });

    runs
}

/// Work of `t` that started before the delete holds a ticket of `t`, and writes a reply to it
/// after the delete has deleted the replies. The delete of the tickets waits for the ticket, and
/// then the reply's foreign key refuses it, with error 1451 or 23503. The delete runs its
/// transaction again, and the second run deletes the reply too. At REPEATABLE READ, the reply
/// waits for the delete's lock on its place in the index of `tenant_id` instead, and the server
/// ends one of the two with a deadlock.
#[laravel::test]
async fn a_delete_runs_again_when_work_of_the_tenant_writes_a_reply_during_it()
-> laravel::Result<()> {
    let deployment = Deployment::new("again_reply");
    let test = async |_| {
        let Some(_) = &deployment.server else {
            return Ok(());
        };
        tenants_beside_t(3).await?;
        let statements = the_binary_log_takes_statements().await?;
        let at_the_tickets = at_the_delete_of("tickets");
        let work = other_work()?;
        let mut held = work.begin().await?;
        let lock = "SELECT id FROM tickets WHERE tenant_id = 't' ORDER BY id LIMIT 1 FOR UPDATE";
        let ticket = central(|| held.query(lock).scalar::<i64>()).await?.unwrap();
        let runs = runs_of_the_delete();

        let work_of_t = async {
            reached(&at_the_tickets).await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let reply = db::query!(
                &mut held,
                "INSERT INTO replies (tenant_id, ticket_id, body) VALUES ('t', {ticket}, 'late')"
            );
            central(|| reply.statement()).await?;
            held.commit().await
        };
        let (deleted, worked) = tokio::join!(tenants::delete(tenant_id("t")), work_of_t);
        work.close().await;

        deleted?;
        if statements {
            assert!(
                worked.is_err() || runs.load(Ordering::SeqCst) == 2,
                "{worked:?}"
            );
        } else {
            worked?;
            assert_eq!(runs.load(Ordering::SeqCst), 2);
        }
        let of_t =
            |table| central(move || db::table(table).filter(col("tenant_id").eq("t")).count());
        assert_eq!([of_t("tickets").await?, of_t("replies").await?], [0, 0]);
        assert!(tenants::find(tenant_id("t")).await?.is_none());
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
}

/// Work of `t` that started before the delete updates the tickets of the other tenants and a
/// ticket of `t`. Then, while the delete waits for that ticket, the work inserts a ticket of `t`,
/// whose foreign key waits for the delete's lock on the row of `t`. Each waits for the other. The
/// server ends the delete, which changed fewer rows, with a deadlock. The delete runs its
/// transaction again after the work commits, and deletes the new ticket too.
#[laravel::test]
async fn a_delete_runs_again_when_work_of_the_tenant_deadlocks_with_it() -> laravel::Result<()> {
    let deployment = Deployment::new("again_deadlock");
    let test = async |_| {
        let Some(_) = &deployment.server else {
            return Ok(());
        };
        tenants_beside_t(3).await?;
        let at_the_tickets = at_the_delete_of("tickets");
        let work = other_work()?;
        let mut held = work.begin().await?;
        let others = "UPDATE tickets SET subject = 'busy' WHERE tenant_id IN ('s', 'u', 'v', 'zz')";
        central(|| held.query(others).statement()).await?;
        let lock = "SELECT id FROM tickets WHERE tenant_id = 't' ORDER BY id LIMIT 1 FOR UPDATE";
        central(|| held.query(lock).scalar::<i64>()).await?;
        let runs = runs_of_the_delete();

        let work_of_t = async {
            reached(&at_the_tickets).await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let ticket = "INSERT INTO tickets (tenant_id, subject) VALUES ('t', 'late')";
            central(|| held.query(ticket).statement()).await?;
            held.commit().await
        };
        let (deleted, worked) = tokio::join!(tenants::delete(tenant_id("t")), work_of_t);
        work.close().await;

        worked?;
        deleted?;
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        let of_t = central(|| Ticket::query().filter(Ticket::tenant_id.eq("t")).count());
        assert_eq!(of_t.await?, 0);
        let busy = central(|| {
            db::table("tickets")
                .filter(col("subject").eq("busy"))
                .count()
        });
        assert_eq!(busy.await?, 8);
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
}

/// A reply of `s` to a ticket of `t` refuses the delete of the tickets of `t` in each run of the
/// delete's transaction. The delete runs it three times, and then returns the foreign key's
/// error. The tenant stays, down, with each of its rows, and a second delete does the rest once
/// the reply is gone.
#[laravel::test]
async fn a_delete_that_fails_in_each_run_keeps_the_tenant_for_a_second_delete()
-> laravel::Result<()> {
    let deployment = Deployment::new("each_run_fails");
    let test = async |_| {
        tenants_beside_t(3).await?;
        let refusing = "INSERT INTO replies (tenant_id, ticket_id, body) SELECT 's', MIN(id), \
                        'refusing' FROM tickets WHERE tenant_id = 't'";
        let application = db::default_connection()?;
        central(|| application.query(refusing).statement()).await?;
        let runs = runs_of_the_delete();

        let bounded =
            tokio::time::timeout(Duration::from_secs(10), tenants::delete(tenant_id("t")));
        let refused = bounded.await.expect("the third run is the last");

        let error = refused.expect_err("the delete deleted a ticket that a reply refers to");
        assert!(db::is_foreign_key_violation(&error), "{error:#}");
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        assert!(
            tenants::find(tenant_id("t"))
                .await?
                .expect("the tenant stays")
                .down
        );
        let of_t = central(|| Ticket::query().filter(Ticket::tenant_id.eq("t")).count());
        assert_eq!(of_t.await?, 3);
        central(|| {
            db::table("replies")
                .filter(col("body").eq("refusing"))
                .delete()
        })
        .await?;
        tenants::delete(tenant_id("t")).await?;
        assert!(tenants::find(tenant_id("t")).await?.is_none());
        Ok(())
    };

    deployment.run(deployment.with_tickets(), test).await
}

/// Inside a transaction of the application's connection, the delete runs once: the error goes to
/// the transaction's owner, which decides what comes next.
#[laravel::test]
async fn a_delete_in_a_transaction_runs_once() -> laravel::Result<()> {
    let deployment = Deployment::new("once_inside");
    let test = async |_| {
        tenants_beside_t(3).await?;
        let refusing = "INSERT INTO replies (tenant_id, ticket_id, body) SELECT 's', MIN(id), \
                        'refusing' FROM tickets WHERE tenant_id = 't'";
        let application = db::default_connection()?;
        central(|| application.query(refusing).statement()).await?;
        let runs = runs_of_the_delete();

        let refused = central(|| db::transaction(async |_| tenants::delete(tenant_id("t")).await));

        let error = refused
            .await
            .expect_err("the delete deleted a ticket that a reply refers to");
        assert!(db::is_foreign_key_violation(&error), "{error:#}");
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        Ok(())
    };

    deployment.run(deployment.with_tickets(), test).await
}

/// Each table of notes of `tests/migrations/tickets`, and the index that the delete of a tenant
/// names for it: one whose first part is the whole tenant column, and that the server reads, a
/// B-tree or a hash. `PRIMARY` comes first, then the order of the names. A table whose name holds
/// a character other than a letter, a digit, or `_`, such as a backtick, gets the builder's
/// statement, which quotes each name as the framework does.
const NOTES_WITH_AN_INDEX_OF_EACH_SHAPE: [(&str, Option<&str>); 9] = [
    ("notes_by_subject", None),
    ("notes_hidden", None),
    ("notes_hidden_beside", Some("tenant")),
    ("notes_full_text", Some("tenant")),
    ("notes_prefix", Some("tenant")),
    ("notes_expression", Some("tenant")),
    ("notes_primary", Some("PRIMARY")),
    ("notes_hashed", Some("tenant")),
    ("notes`quoted", None),
];

/// Whether MySQL refuses a change of a table without transactions, such as `notes_hashed`, in a
/// transaction. It does with `enforce_gtid_consistency` ON, the default of MySQL 26.10.
async fn refuses_a_table_without_transactions() -> laravel::Result<bool> {
    let application = db::default_connection()?;
    if application.driver() != Driver::MySql {
        return Ok(false);
    }
    let refuses = "SELECT CAST(@@GLOBAL.enforce_gtid_consistency = 'ON' AS SIGNED)";

    Ok(central(|| application.query(refuses).scalar::<i64>()).await? == Some(1))
}

/// On MySQL and MariaDB, the delete names an index of a tenant table only when the server reads
/// the tenant's rows through it alone. An index whose first part is another column, or an
/// expression, reads other rows. The server refuses a hint of an invisible or ignored index with
/// error 1176. It reads a full-text index with a scan, and a prefix index reads the rows of each
/// tenant whose ID starts the same, such as `acmes` beside `acme`. The test asserts the index
/// that each delete names, and that the server reads that index for the same statement of the
/// tenant `acmes`, which still has a row beside a row of `beta`. Where the server refuses a table
/// without transactions, the delete fails and keeps the tenant, until the table has them.
#[laravel::test]
async fn a_delete_names_only_an_index_that_reads_the_tenant_rows_alone() -> laravel::Result<()> {
    let deployment = Deployment::new("index_shapes");
    let test = async |_| {
        let application = db::default_connection()?;
        if !matches!(application.driver(), Driver::MySql | Driver::MariaDb) {
            return Ok(());
        }
        let acme = tenant_id("acme");
        tenants::create().id(&acme).await?;
        tenants::create().id(tenant_id("acmes")).await?;
        let quoted = |table: &str| format!("`{}`", table.replace('`', "``"));
        for (table, _) in NOTES_WITH_AN_INDEX_OF_EACH_SHAPE {
            let table = quoted(table);
            let notes = format!(
                "INSERT INTO {table} (tenant_id, subject) VALUES ('acme', 'one'), ('acme', \
                 'two'), ('acmes', 'three'), ('beta', 'four')"
            );
            central(|| application.query(AssertSqlSafe(notes)).statement()).await?;
        }
        if refuses_a_table_without_transactions().await? {
            assert!(tenants::delete(&acme).await.is_err());
            assert!(tenants::find(&acme).await?.is_some());
            let transactional = "ALTER TABLE notes_hashed ENGINE = InnoDB";
            central(|| application.query(transactional).statement()).await?;
        }
        let deletes = Arc::new(Mutex::new(Vec::new()));
        db::listen({
            let deletes = Arc::clone(&deletes);
            move |query| {
                if query.sql.to_lowercase().starts_with("delete") {
                    deletes.lock().unwrap().push(query.sql.clone());
                }
            }
        });

        tenants::delete(&acme).await?;

        let deletes = deletes.lock().unwrap().clone();
        for (table, index) in NOTES_WITH_AN_INDEX_OF_EACH_SHAPE {
            let of_the_table = quoted(table);
            let sql = deletes
                .iter()
                .find(|sql| sql.contains(&of_the_table))
                .unwrap_or_else(|| panic!("no delete of `{table}`: {deletes:#?}"));
            let named = sql
                .split("force index (`")
                .nth(1)
                .and_then(|rest| rest.split('`').next());
            assert_eq!(named, index, "{sql}");
            if index.is_some() {
                let of_the_tenant_beside = sql.replace("= 'acme'", "= 'acmes'");
                let plan = plan_of(&of_the_tenant_beside).await?;
                assert_eq!(plan.key.as_deref(), index, "{table}");
                assert_ne!(plan.r#type, "ALL", "{table}");
            }
            let left = format!(
                "SELECT COUNT(*) FROM {} WHERE tenant_id LIKE 'acme%'",
                quoted(table)
            );
            let left = central(|| application.query(AssertSqlSafe(left)).scalar::<i64>());
            assert_eq!(left.await?, Some(1), "{table}");
        }
        Ok(())
    };

    deployment.run(deployment.with_index_shapes(), test).await
}

/// Gives `zz` 300 more tickets, each with a reply, so that the server reads `tickets` with a
/// scan for a statement of `zz` that its index doesn't serve alone.
async fn more_tickets_of_zz() -> laravel::Result<()> {
    central(|| async {
        let tickets =
            (0..300).map(|n| values! { tenant_id: "zz", subject: format!("zz more {n}") });
        db::table("tickets")
            .insert(tickets.collect::<Vec<_>>())
            .await?;
        let application = db::default_connection()?;
        let a_reply_to_each = "INSERT INTO replies (tenant_id, ticket_id, body) SELECT tenant_id, \
                               id, subject FROM tickets WHERE subject LIKE 'zz more %'";
        application.query(a_reply_to_each).statement().await?;
        let statistics = match application.driver() {
            Driver::Postgres => "ANALYZE tickets, replies",
            Driver::Sqlite => "ANALYZE",
            _ => "ANALYZE TABLE tickets, replies",
        };
        application.query(statistics).statement().await?;
        Ok(())
    })
    .await
}

/// Work of `zz` locks its last ticket, at REPEATABLE READ. The delete of `t`, with 300 rows, then
/// deletes the tickets of `t` and waits for a domain that other work holds. Then the work of `zz`
/// deletes rows of its own with a statement that the server runs as a scan, which waits for the
/// locked tickets of `t`. Each commits. On MySQL and MariaDB, the delete reads each table through
/// the index of its tenant column, so it doesn't wait for the locked ticket of `zz`. Through a
/// scan, it would, and the server would end the work of `zz` with a deadlock.
#[laravel::test]
async fn a_scan_of_another_tenant_beside_the_delete_of_a_large_tenant_commits()
-> laravel::Result<()> {
    let deployment = Deployment::new("scan_beside");
    let test = async |_| {
        let Some(_) = &deployment.server else {
            return Ok(());
        };
        tenants_beside_t(300).await?;
        more_tickets_of_zz().await?;
        let its_own = "DELETE FROM tickets WHERE tenant_id = 'zz' AND subject = 'none'";
        let mysql = matches!(
            db::default_connection()?.driver(),
            Driver::MySql | Driver::MariaDb
        );
        if mysql {
            assert_eq!(plan_of(its_own).await?.r#type, "ALL", "no scan");
        }
        let work = other_work()?;
        let mut zz = work.begin().await?;
        let last = central(|| {
            let of_zz = db::table("tickets").filter(col("tenant_id").eq("zz"));
            of_zz.max::<i64>("id")
        });
        let last = last.await?.unwrap();
        let lock = db::query!(
            &mut zz,
            "UPDATE tickets SET subject = 'locked' WHERE id = {last}"
        );
        central(|| lock.statement()).await?;
        let at_the_domains = at_the_delete_of("domains");
        let holder = other_work()?;
        let held = hold_the_domain_of_t(&holder).await?;

        let work_of_zz = async {
            reached(&at_the_domains).await?;
            let after_a_while = async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                held.commit().await
            };
            let (scanned, committed) =
                tokio::join!(central(|| zz.query(its_own).statement()), after_a_while);
            committed?;
            scanned?;
            zz.commit().await
        };
        let (deleted, worked) = tokio::join!(tenants::delete(tenant_id("t")), work_of_zz);
        holder.close().await;
        work.close().await;

        let worked = worked.map_err(|error| format!("{error}"));
        let deleted = deleted.map_err(|error| format!("{error}"));
        assert!(
            worked.is_ok() && deleted.is_ok(),
            "the work of `zz`: {worked:?}, and the delete of `t`: {deleted:?}"
        );
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
}

/// The delete of `t`, with 300 rows, waits for a domain that other work holds, with the locks of
/// its rows. The delete of `zz`, with 302 rows, waits for none of them: it reads each table
/// through the index of its tenant column. Through a scan, it would wait for the rows of `t`.
#[laravel::test]
async fn the_delete_of_a_large_tenant_waits_for_no_delete_of_another() -> laravel::Result<()> {
    let deployment = Deployment::new("two_deletes");
    let test = async |_| {
        let Some(_) = &deployment.server else {
            return Ok(());
        };
        tenants_beside_t(300).await?;
        more_tickets_of_zz().await?;
        let at_the_domains = at_the_delete_of("domains");
        let holder = other_work()?;
        let held = hold_the_domain_of_t(&holder).await?;

        let delete_of_zz = async {
            reached(&at_the_domains).await?;
            let started = Instant::now();
            let deleted = tenants::delete(tenant_id("zz")).await;
            let took = started.elapsed();
            held.commit().await?;
            Ok::<_, laravel::Error>((deleted, took))
        };
        let (deleted_t, deleted_zz) = tokio::join!(tenants::delete(tenant_id("t")), delete_of_zz);
        holder.close().await;

        let (deleted_zz, took) = deleted_zz?;
        let deleted_zz = deleted_zz.map_err(|error| format!("{error}"));
        assert!(
            deleted_zz.is_ok() && took < Duration::from_millis(1000),
            "the delete of `zz` beside the delete of `t` took {took:?}: {deleted_zz:?}"
        );
        deleted_t?;
        for id in ["t", "zz"] {
            assert!(tenants::find(tenant_id(id)).await?.is_none());
        }
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
}

/// A transaction from `begin`, outside its `scope`, writes a ticket of `acme` and keeps it. The
/// delete doesn't join that transaction: it runs apart from it, as other work does. So it waits for
/// the transaction's locks, and gives up. The end of a wait for a lock doesn't make the delete run
/// again, since the lock stays. On PostgreSQL, the delete's transaction waits at the lock of the
/// tenant's row. On MySQL and MariaDB, the ticket's foreign key holds that row, so the delete
/// waits before its transaction, as it takes the tenant down. The tenant stays, and a second
/// delete does the rest after the transaction ends.
#[laravel::test]
async fn a_delete_beside_a_begun_transaction_runs_apart_from_it() -> laravel::Result<()> {
    let deployment = Deployment::new("begun_apart");
    let test = async |_| {
        let Some(_) = &deployment.server else {
            return Ok(());
        };
        let acme = tenant_id("acme");
        tenants::create().id(&acme).await?;
        let mut begun = db::default_connection()?.begin().await?;
        let ticket = "INSERT INTO tickets (tenant_id, subject) VALUES ('acme', 'kept')";
        central(|| begun.query(ticket).statement()).await?;
        let runs = runs_of_the_delete();

        let apart = tenants::delete(&acme).await;

        let error = apart.expect_err("the delete joined the transaction of `begin`");
        assert!(waited_for_a_lock(&error), "{error:#}");
        let runs = runs.load(Ordering::SeqCst);
        assert!(
            runs <= 1,
            "the delete ran {runs} times: a second run meets the same lock"
        );
        assert!(tenants::find(&acme).await?.is_some(), "the tenant stays");
        begun.rollback().await?;
        tenants::delete(&acme).await?;
        assert!(tenants::find(&acme).await?.is_none());
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
}

/// A MariaDB server takes a `mysql://` URL, and a MySQL server a `mariadb://` URL. The delete's
/// connection of its own reads its isolation level on the server, so it works with each.
#[laravel::test]
async fn a_delete_works_with_a_url_that_names_the_other_server() -> laravel::Result<()> {
    let Ok(url) = std::env::var("TENANTRY_TEST_DATABASE") else {
        return Ok(());
    };
    let other = if let Some(rest) = url.strip_prefix("mysql:") {
        format!("mariadb:{rest}")
    } else if let Some(rest) = url.strip_prefix("mariadb:") {
        format!("mysql:{rest}")
    } else {
        return Ok(());
    };
    let deployment = Deployment {
        name: "other_server",
        server: Some(other),
    };
    let test = async |_| {
        let acme = tenant_id("acme");
        tenants::create().id(&acme).domain("acme.test").await?;

        tenants::delete(&acme).await?;

        assert!(tenants::find(&acme).await?.is_none());
        Ok(())
    };

    deployment.run(deployment.without_databases(), test).await
}

/// A delete inside a transaction of the application's connection runs in that transaction. So it
/// deletes the ticket that the transaction wrote, and waits for no lock of the transaction.
#[laravel::test]
async fn a_delete_in_a_transaction_deletes_what_the_transaction_wrote() -> laravel::Result<()> {
    let deployment = Deployment::new("in_a_transaction");
    let test = async |_| {
        let acme = tenant_id("acme");
        tenants::create().id(&acme).await?;
        run(&acme, common::write_ticket).await?;

        let left = central(|| {
            db::transaction(async |_| {
                let ticket = values! { tenant_id: "acme", subject: "unwritten" };
                db::table("tickets").insert(ticket).await?;
                tenants::delete(&acme).await?;
                db::table("tickets").count().await
            })
        });

        assert_eq!(left.await?, 0);
        assert_eq!(every_ticket().await?, [0, 0]);
        assert!(tenants::find(&acme).await?.is_none());
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
}

/// A task that a transaction of the application's connection spawned can't join the
/// transaction. Its delete fails before it changes anything, as each query of the task does.
#[laravel::test]
async fn a_delete_in_a_task_that_a_transaction_spawned_changes_nothing() -> laravel::Result<()> {
    let deployment = Deployment::new("spawned_delete");
    let test = async |_| {
        let acme = tenant_id("acme");
        tenants::create().id(&acme).await?;
        run(&acme, common::write_ticket).await?;

        let deleted = central(|| {
            db::transaction(async |_| {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the task is the case: it runs outside the transaction's task"
                )]
                let task = laravel::task::spawn(tenants::delete(tenant_id("acme")));
                Ok(task.await.expect("the delete doesn't panic"))
            })
        })
        .await?;

        let error = deleted.expect_err("the delete joined a transaction of another task");
        assert!(
            error
                .to_string()
                .contains("transaction open in another task"),
            "{error}"
        );
        let acme = tenants::find(&acme).await?.expect("the tenant stays");
        assert!(!acme.down);
        assert_eq!(every_ticket().await?, [1, 1]);
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
}

/// On MySQL and MariaDB, each statement of the delete's transaction runs on a connection of its
/// own, the statement of a tenant model that names the application's connection too. On
/// PostgreSQL and SQLite, each statement of the transaction runs on the application's connection.
/// SQLite opens no other. PostgreSQL opens one for the late read of the list, which only reads,
/// outside the transaction. The transaction locks the tenant's row first, then deletes the rows of each
/// table once. Each statement joins the transaction, so each runs on its one session. On MySQL
/// and MariaDB, the server's general log shows that session, and each delete of a table with an
/// index that starts with the tenant column names that index.
#[laravel::test]
async fn each_statement_of_a_delete_runs_on_one_connection() -> laravel::Result<()> {
    let deployment = Deployment::new("one_connection");
    let test = async |_| {
        let id = tenant_id("one_session");
        tenants::create().id(&id).await?;
        run(&id, common::write_ticket).await?;
        let driver = db::default_connection()?.driver();
        let mysql = matches!(driver, Driver::MySql | Driver::MariaDb);
        let server = deployment.server().filter(|_| mysql);
        let mut since = None;
        if let Some(server) = &server {
            since = server
                .query("SELECT CAST(NOW(6) AS CHAR)")
                .scalar::<String>()
                .await?;
            let log = "SET GLOBAL log_output = 'TABLE', GLOBAL general_log = 'ON'";
            server.query(log).statement().await?;
        }
        let sent = Arc::new(Mutex::new(Vec::new()));
        db::listen({
            let sent = Arc::clone(&sent);
            move |query| {
                let statement = (
                    query.connection.clone(),
                    query.sql.to_lowercase(),
                    query.joined_transaction,
                );
                sent.lock().unwrap().push(statement);
            }
        });

        tenants::delete(&id).await?;

        let sent = sent.lock().unwrap().clone();
        let own = if mysql { "on-demand" } else { "app" };
        let of_the_transaction: Vec<_> = sent
            .iter()
            .filter(|(_, sql, _)| {
                let locks = sql.contains("for update") || sql.contains("generation");
                sql.starts_with("delete") || locks
            })
            .collect();
        let tables: Vec<_> = of_the_transaction
            .iter()
            .map(|(connection, sql, _)| {
                let words: Vec<_> = sql.split_whitespace().collect();
                let from = words.iter().position(|word| *word == "from").unwrap();
                (
                    connection.as_str(),
                    words[from + 1].trim_matches(['`', '"']),
                )
            })
            .collect();
        let locks_then_one_pass = [
            "tenant_gates",
            "tenants",
            "replies",
            "tickets",
            "domains",
            "tenant_impersonations",
            "tenant_gates",
            "tenants",
        ];
        let sqlite_takes_no_row_lock = |at: &usize| driver != Driver::Sqlite || *at != 1;
        let expected: Vec<_> = (0..locks_then_one_pass.len())
            .filter(sqlite_takes_no_row_lock)
            .map(|at| (own, locks_then_one_pass[at]))
            .collect();
        assert_eq!(tables, expected);
        for (_, sql, joined) in &of_the_transaction {
            assert!(joined, "outside the transaction: {sql}");
            let by_the_index = sql.contains("force index (");
            let by_the_key = [" `tenants` ", " `tenant_gates` "];
            let indexed = sql.starts_with("delete")
                && !by_the_key.iter().any(|by_the_key| sql.contains(by_the_key));
            assert_eq!(by_the_index, mysql && indexed, "{sql}");
        }
        if own == "app" {
            let mut others = sent.iter().filter(|(name, ..)| name != "app");
            let late = |(_, sql, joined): &(_, String, _)| !joined && sql.starts_with("select");
            assert!(others.all(|sent| driver == Driver::Postgres && late(sent)));
        }
        if let Some(server) = server {
            server
                .query("SET GLOBAL general_log = 'OFF'")
                .statement()
                .await?;
            let sessions = db::query!(
                &server,
                "SELECT COUNT(DISTINCT thread_id) FROM mysql.general_log WHERE event_time >= \
                 {since} AND CAST(argument AS CHAR) LIKE '%one\\_session%' AND CAST(argument AS \
                 CHAR) LIKE '%delete%'"
            );
            assert_eq!(sessions.scalar::<i64>().await?, Some(1));
            server.close().await;
        }
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
}

/// With the binary log on and `binlog_format` at `STATEMENT`, MySQL and MariaDB refuse a write at
/// READ COMMITTED with error 1665. So there the delete runs at REPEATABLE READ. CI's MySQL has
/// the binary log on, and its MariaDB has it off.
#[laravel::test]
async fn a_delete_works_where_the_binary_log_takes_statements() -> laravel::Result<()> {
    let deployment = Deployment::new("statement_log");
    let test = async |_| {
        let acme = tenant_id("acme");
        tenants::create().id(&acme).await?;
        run(&acme, common::write_ticket).await?;

        tenants::delete(&acme).await?;

        assert_eq!(every_ticket().await?, [0, 0]);
        assert!(tenants::find(&acme).await?.is_none());
        Ok(())
    };

    let mut initialize = deployment.short_waits();
    let mysql = deployment
        .server
        .as_ref()
        .is_some_and(|url| !url.starts_with("postgres"));
    if mysql {
        initialize.push("SET SESSION binlog_format = 'STATEMENT'");
    }
    let app = deployment.with_tickets_that_run(initialize);
    deployment.run(app, test).await
}

/// A read after a delete, in the same request or command, reads the writer, as after any write of
/// the application's connection. A replica that hasn't applied the delete yet still has the
/// tenant. The test's replica is a database that holds the tenant's row: no server replicates it.
/// A second delete that finds the tenant on the replica reads its gate on the writer, and gets
/// "the tenant doesn't exist".
#[laravel::test]
async fn a_read_after_a_delete_reads_the_writer_and_not_a_replica() -> laravel::Result<()> {
    let deployment = Deployment::new("replica");
    let replica = format!("{}replica", deployment.prefix());
    let url = deployment.url(&replica);
    let provider = TenantryServiceProvider::new().identify(by::domain());
    let app = deployment
        .configure()
        .with_config({
            let url = url.clone();
            move |config, _| {
                let app = config.database.connections.get_mut("app").unwrap();
                app.read = Some(laravel::config::database::Endpoint::new(url.clone()));
            }
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
    let test = async |_| {
        if let Some(server) = deployment.server() {
            let create = format!("CREATE DATABASE {}", quoted(&server, &replica));
            server.query(AssertSqlSafe(create)).statement().await?;
            server.close().await;
        }
        let lagging = db::manager().connect(ConnectionConfig::new(url.clone()))?;
        lagging
            .schema()
            .create("tenants", |table| {
                table.string("id").primary();
                table.json("data");
                table.boolean("down").default(false);
                table.string("generation").nullable();
            })
            .await?;
        lagging
            .schema()
            .create("domains", |table| {
                table.id();
                table.string("domain");
                table.string("tenant_id");
            })
            .await?;
        let row = values! { id: "acme", data: &json!({}), down: true };
        lagging.table("tenants").insert(row).await?;
        lagging.close().await;
        let acme = tenant_id("acme");
        tenants::create().id(&acme).await?;
        tenants::down(&acme).await?;
        let application = db::default_connection()?;
        application.set_record_modification_state(false);

        tenants::delete(&acme).await?;

        assert!(application.has_modified_records());
        assert!(tenants::find(&acme).await?.is_none());
        application.set_record_modification_state(false);
        let again = tenants::delete(&acme).await.unwrap_err();
        assert!(
            matches!(again.downcast_ref(), Some(Error::UnknownTenant { .. })),
            "a delete that the replica sends to a tenant that the writer doesn't have: {again:#}"
        );
        Ok(())
    };

    deployment.run(app, test).await
}

/// On MySQL and MariaDB, the delete opens a connection of its own. When the server refuses it,
/// the delete fails before its transaction, and the tenant stays, down, with its domain. A second
/// delete does the rest. The account of the test has room for one connection, which the
/// application's own holds.
#[laravel::test]
async fn a_delete_that_the_server_refuses_a_connection_keeps_the_tenant_for_a_second_delete()
-> laravel::Result<()> {
    let deployment = Deployment::new("no_second_connection");
    let test = async |_| {
        let Some(server) = deployment.server() else {
            return Ok(());
        };
        if server.driver() == Driver::Postgres {
            return Ok(());
        }
        let account = "'tenantry_no_second_connection'@'%'";
        for statement in [
            format!("DROP USER IF EXISTS {account}"),
            format!("CREATE USER {account} IDENTIFIED BY 'secret' WITH MAX_USER_CONNECTIONS 1"),
            format!("GRANT ALL ON tenantry_no_second_connection.* TO {account}"),
        ] {
            server.query(AssertSqlSafe(statement)).statement().await?;
        }
        let central = deployment.url(&deployment.central());
        let (scheme, host) = central.split_once("://").unwrap();
        let host = host.split_once('@').unwrap().1;
        let mut limited = ConnectionConfig::new(format!(
            "{scheme}://tenantry_no_second_connection:secret@{host}"
        ));
        limited.max_connections = 1;
        db::manager().add_connection("limited", limited);
        let acme = tenant_id("acme");
        tenants::create().id(&acme).domain("acme.test").await?;

        let refused = db::using_connection("limited", tenants::delete(&acme)).await;

        let error = refused.expect_err("the server gave the delete a second connection");
        let error = format!("{error:#}");
        assert!(
            error.starts_with("the delete of the tenant `acme` runs on a connection of its own")
                && error.contains("max_user_connections"),
            "{error}"
        );
        let acme_row = tenants::find(&acme).await?.expect("the tenant stays");
        assert!(acme_row.down);
        assert_eq!(acme_row.domains, ["acme.test"]);
        let unlimited = format!("ALTER USER {account} WITH MAX_USER_CONNECTIONS 0");
        server.query(AssertSqlSafe(unlimited)).statement().await?;
        db::using_connection("limited", tenants::delete(&acme)).await?;
        assert!(tenants::find(&acme).await?.is_none());
        db::manager().connection("limited")?.close().await;
        let dropped = format!("DROP USER {account}");
        server.query(AssertSqlSafe(dropped)).statement().await?;
        server.close().await;
        Ok(())
    };

    deployment.run(deployment.without_databases(), test).await
}

/// A delete whose future is dropped while it waits for a lock commits nothing. The server rolls
/// its transaction back, and a second delete waits for no lock of it.
#[laravel::test]
async fn a_delete_that_ends_before_its_end_keeps_the_tenant_for_a_second_delete()
-> laravel::Result<()> {
    let deployment = Deployment::new("cancelled_delete");
    let test = async |_| {
        let Some(_) = &deployment.server else {
            return Ok(());
        };
        let t = tenant_id("t");
        tenants::create().id(&t).domain("t.test").await?;
        run(&t, common::write_ticket).await?;
        let at_the_domains = at_the_delete_of("domains");
        let holder = other_work()?;
        let held = hold_the_domain_of_t(&holder).await?;

        let waits_for_the_domain = async {
            reached(&at_the_domains).await?;
            tokio::time::sleep(Duration::from_millis(300)).await;
            Ok::<_, laravel::Error>(())
        };
        tokio::select! {
            deleted = tenants::delete(&t) => panic!("the delete ended without the domain: {deleted:?}"),
            waited = waits_for_the_domain => waited?,
        }
        held.commit().await?;
        holder.close().await;

        assert_eq!(every_ticket().await?, [1, 1]);
        assert!(tenants::find(&t).await?.expect("the tenant stays").down);
        tenants::delete(&t).await?;
        assert_eq!(every_ticket().await?, [0, 0]);
        assert!(tenants::find(&t).await?.is_none());
        Ok(())
    };

    let app = deployment.with_tickets_that_run(deployment.short_waits());
    deployment.run(app, test).await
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
        // A tenant that is in the `tenants` table, with its gate, and whose database isn't built.
        let unbuilt = async |id: &TenantId| {
            let generation = "01jf3k5f0v8xg1m7c9q2r4t6yw";
            let tenant = values! { id: id.as_str(), data: &json!({}), generation: generation };
            central(|| db::table("tenants").insert(tenant)).await?;
            let gate = values! { id: id.as_str(), generation: generation };
            central(|| db::table("tenant_gates").insert(gate)).await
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
