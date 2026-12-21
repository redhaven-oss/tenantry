#![allow(
    dead_code,
    unused_imports,
    unused_macros,
    reason = "each test file uses a part of this module"
)]

use std::collections::BTreeSet;
use std::future::{IntoFuture, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};
use std::task::Poll;

use laravel::config::database::ConnectionConfig;
#[expect(
    clippy::disallowed_types,
    reason = "the tests create and drop databases by hand, as a person does"
)]
use laravel::db::AssertSqlSafe;
use laravel::db::{self, Connection, Driver, values};
use laravel::foundation::ApplicationBuilder;
use laravel::model::{HasMany, create, model, row};
use laravel::testing::prelude::*;
use redhaven_tenantry::{TenantId, TenantModel, TenantryServiceProvider, by};

#[model]
pub struct User {
    pub id: i64,
    pub name: String,
    #[has_many(filter = Project::scope())]
    pub projects: HasMany<Project>,
    #[has_many]
    pub unscoped_projects: HasMany<Project>,
}

#[redhaven_tenantry::tenant_model]
#[model]
pub struct Project {
    pub id: i64,
    pub tenant_id: i64,
    pub user_id: i64,
    pub name: String,
}

/// An application with one database, in which `projects` is a tenant table.
pub fn create() -> Application {
    configure()
        .with_providers(|providers| {
            providers.add(TenantryServiceProvider::new().tenant_model::<Project>());
        })
        .refresh_database()
        .create()
}

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_migrations(app_migrations())
        .with_config(|config, _| {
            config.database.default = "app".into();
            config.database.add_connection("app", memory());
        })
}

laravel::db::migrations!(pub fn app_migrations = "tests/migrations/app");
redhaven_tenantry::tenant_migrations!(pub fn tenant_migrations = "tests/migrations/tenant");
laravel::db::migrations!(pub fn ticket_migrations = "tests/migrations/tickets");
laravel::db::migrations!(pub fn table_migrations = "tests/migrations/tenant_tables");

/// What a statement hook gives: `Ok` lets the statement run.
pub type Hook = Arc<dyn Fn(&str) -> laravel::Result<()> + Send + Sync>;

/// A provider that boots before Tenantry's, so it sees each statement of Tenantry's boot. It
/// keeps the SQL of each statement that the application tried, and of each that ran, in lower
/// case, and gives each statement that the application tries to `hook` first.
#[derive(Clone)]
pub struct Before {
    pub tried: Arc<Mutex<Vec<String>>>,
    pub ran: Arc<Mutex<Vec<String>>>,
    pub hook: Hook,
}

impl Before {
    pub fn watching() -> Self {
        Self::hooking(|_| Ok(()))
    }

    pub fn hooking(hook: impl Fn(&str) -> laravel::Result<()> + Send + Sync + 'static) -> Self {
        Self {
            tried: Arc::default(),
            ran: Arc::default(),
            hook: Arc::new(hook),
        }
    }

    /// How many statements that `at` picks the application tried.
    pub fn tried(&self, at: impl Fn(&str) -> bool) -> usize {
        self.tried
            .lock()
            .unwrap()
            .iter()
            .filter(|sql| at(sql))
            .count()
    }

    /// How many statements that `at` picks ran.
    pub fn ran(&self, at: impl Fn(&str) -> bool) -> usize {
        self.ran
            .lock()
            .unwrap()
            .iter()
            .filter(|sql| at(sql))
            .count()
    }
}

impl laravel::foundation::ServiceProvider for Before {
    async fn boot(&self, app: &laravel::container::Container) -> laravel::Result<()> {
        let manager = app.resolve::<db::DatabaseManager>().await?;
        let (tried, hook) = (Arc::clone(&self.tried), Arc::clone(&self.hook));
        manager.before_executing(move |query| {
            let sql = query.sql.to_ascii_lowercase();
            tried.lock().unwrap().push(sql.clone());
            hook(&sql)
        });
        let ran = Arc::clone(&self.ran);
        manager.listen(move |query| ran.lock().unwrap().push(query.sql.to_ascii_lowercase()));
        Ok(())
    }
}

/// A tenant model whose tenant column is text, with a foreign key to `tenants.id` that refuses the
/// delete of a tenant that has tickets. It names the application's connection, as a tenant model
/// beside a database for each tenant does. `tests/migrations/tickets` has its table, which needs
/// the `tenants` table.
#[redhaven_tenantry::tenant_model]
#[model(connection = "app")]
pub struct Ticket {
    pub id: i64,
    pub tenant_id: String,
    pub subject: String,
}

/// Writes a ticket and a reply for the current tenant, with its ID as their text. `replies` is a
/// tenant table without a tenant model. The reply names the application's connection, as the
/// ticket does, so both stay in the application's database beside a database for each tenant.
pub async fn write_ticket() -> laravel::Result<()> {
    let name: String = redhaven_tenantry::id()?;
    let ticket = create!(Ticket {
        subject: name.clone()
    })
    .await?;
    let reply = values! { tenant_id: &name, ticket_id: ticket.id, body: &name };
    db::connection("app")?
        .table("replies")
        .insert(reply)
        .await?;
    Ok(())
}

#[model]
pub struct Note {
    pub id: i64,
    pub body: String,
}

/// An application in which each tenant has a database of its own, and the central database has
/// the `tenants` table.
pub fn with_databases() -> Application {
    with_provider(TenantryServiceProvider::new().tenant_database(tenant_migrations()))
}

pub fn with_provider(provider: TenantryServiceProvider) -> Application {
    configure()
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// The database of the application. `TENANTRY_TEST_DATABASE` holds the URL of a PostgreSQL, MySQL,
/// or MariaDB database. Without it, each connection gets a new, empty SQLite database.
pub fn memory() -> ConnectionConfig {
    if let Ok(url) = std::env::var("TENANTRY_TEST_DATABASE") {
        return ConnectionConfig::new(url);
    }
    let mut connection = ConnectionConfig::new("sqlite::memory:");
    connection.max_connections = 1;
    connection
}

/// The databases of one test. Each test has its own, so the tests run at the same time.
pub struct Deployment {
    /// The start of the name of each database of the test. No test's name starts another's.
    pub name: &'static str,
    /// `TENANTRY_TEST_DATABASE`: a database on the server that the test uses. Without it, the
    /// test uses SQLite files.
    pub server: Option<String>,
}

impl Deployment {
    pub fn new(name: &'static str) -> Self {
        let server = std::env::var("TENANTRY_TEST_DATABASE").ok();

        Self { name, server }
    }

    /// The URL of the database with the name `database`.
    pub fn url(&self, database: &str) -> String {
        let Some(url) = &self.server else {
            // A SQLite file takes one write at a time. Under the load, a request can wait longer
            // than the usual 5 seconds for its turn.
            let directory = self.directory();
            return format!("sqlite://{directory}/{database}.sqlite?mode=rwc&busy_timeout=60000");
        };

        format!("{}{database}", &url[..=url.rfind('/').unwrap()])
    }

    pub fn directory(&self) -> String {
        format!("{}/production/{}", env!("CARGO_TARGET_TMPDIR"), self.name)
    }

    /// A tenant's database is this prefix, then the tenant's ID.
    pub fn prefix(&self) -> String {
        format!("tenantry_{}_", self.name)
    }

    pub fn central(&self) -> String {
        format!("tenantry_{}", self.name)
    }

    pub fn configure(&self) -> ApplicationBuilder {
        let central = self.url(&self.central());

        Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_env("APP_ENV", "production")
            .with_env("CENTRAL_DOMAINS", "app.test")
            .with_env("TENANT_DATABASE_PREFIX", self.prefix())
            .with_env("TENANT_DATABASE_MAX_CONNECTIONS", "3")
            .with_migrations(app_migrations())
            .with_config(move |config, _| {
                config.database.default = "app".into();
                config
                    .database
                    .add_connection("app", ConnectionConfig::new(central.clone()));
            })
    }

    /// Runs `test` in `app`, on new databases. The databases are new, with the list of tenant
    /// tables, before `app` boots: its boot records its tenant tables there. Without the list, the
    /// record would run again each second, and its statements would reach the hooks of the test.
    /// The process that makes the list runs in `testing`, so it records nothing itself.
    pub async fn run<T>(
        &self,
        app: Application,
        test: impl AsyncFnOnce(Application) -> laravel::Result<T>,
    ) -> laravel::Result<T> {
        self.configure()
            .create()
            .scope(async || self.reset().await)
            .await?;
        let records_nothing = "testing";
        let migrator = self
            .configure()
            .with_env("APP_ENV", records_nothing)
            .with_providers(|providers| {
                providers.add(TenantryServiceProvider::new().identify(by::domain()));
            })
            .create();
        migrator
            .scope(async || {
                migrator
                    .command("migrate --force")
                    .await
                    .assert_successful();
            })
            .await;
        app.clone()
            .scope(async || {
                app.command("migrate --force").await.assert_successful();
                test(app).await
            })
            .await
    }

    /// Removes the databases that an earlier run of the test left.
    pub async fn reset(&self) -> laravel::Result<()> {
        let Some(server) = self.server() else {
            let _ = std::fs::remove_dir_all(self.directory());
            std::fs::create_dir_all(self.directory())?;
            return Ok(());
        };
        let left = self.databases(&server).await?;
        for database in left.iter().chain([&self.central()]) {
            let force = match server.driver() {
                Driver::Postgres => " WITH (FORCE)",
                _ => "",
            };
            let drop = format!(
                "DROP DATABASE IF EXISTS {}{force}",
                quoted(&server, database)
            );
            server.query(AssertSqlSafe(drop)).statement().await?;
        }
        let create = format!("CREATE DATABASE {}", self.central());
        server.query(AssertSqlSafe(create)).statement().await?;
        server.close().await;

        Ok(())
    }

    /// A connection to the server, on the database that always exists.
    pub fn server(&self) -> Option<Connection> {
        let mut server = ConnectionConfig::new(self.server.clone()?);
        server.max_connections = 1;

        Some(db::manager().connect(server).unwrap())
    }

    /// The databases of the test's tenants that the server has. A set, because the server lists
    /// them in no fixed order.
    pub async fn databases(&self, server: &Connection) -> laravel::Result<BTreeSet<String>> {
        let names = match server.driver() {
            Driver::Postgres => "SELECT datname::text FROM pg_database",
            _ => "SELECT CAST(schema_name AS CHAR) FROM information_schema.schemata",
        };
        let names = server.query(names).select_as::<String>().await?;
        let prefix = self.prefix();

        Ok(names
            .into_iter()
            .filter(|name| name.starts_with(&prefix))
            .collect())
    }
}

/// `database` as the server reads a name. A UUID has `-` in it.
pub fn quoted(server: &Connection, database: &str) -> String {
    match server.driver() {
        Driver::Postgres => format!("\"{database}\""),
        _ => format!("`{database}`"),
    }
}

/// Taylor has Alpha and Beta in tenant 1 and Gamma in tenant 2. Abigail has no project. Returns
/// Taylor.
pub async fn seed() -> laravel::Result<User> {
    let taylor = create!(User { name: "Taylor" }).await?;
    create!(User { name: "Abigail" }).await?;
    let project = |tenant_id, name: &str| {
        row!(Project {
            tenant_id,
            user_id: taylor.id,
            name
        })
    };
    Project::insert([project(1, "Alpha"), project(1, "Beta"), project(2, "Gamma")]).await?;

    Ok(taylor)
}

/// The ID of the project with the name `name`. A database gives the next test other IDs.
pub async fn project(name: &str) -> laravel::Result<i64> {
    let ids = Project::query().filter(Project::name.eq(name));
    let ids = redhaven_tenantry::central(|| ids.pluck(Project::id)).await?;
    Ok(ids[0])
}

/// The names of the projects of every tenant.
pub async fn names() -> laravel::Result<Vec<String>> {
    redhaven_tenantry::central(|| Project::query().order_by(Project::id).pluck(Project::name)).await
}

/// The statements that reach the database from now on.
pub fn statements() -> Arc<Mutex<Vec<String>>> {
    let statements = Arc::new(Mutex::new(Vec::new()));
    db::listen({
        let statements = Arc::clone(&statements);
        move |query| statements.lock().unwrap().push(query.sql.clone())
    });
    statements
}

/// The tenant's ID that `text` names. A test's IDs are valid, so it panics on one that isn't.
pub fn tenant_id(text: impl AsRef<str>) -> TenantId {
    text.as_ref().parse().unwrap()
}

/// The message of the panic that `work` ends in, or `None` when it ends without one. The
/// framework's database assertions panic when they fail.
pub async fn panic_of(work: impl IntoFuture<Output = ()>) -> Option<String> {
    let mut work = Box::pin(work.into_future());
    poll_fn(
        |cx| match catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx))) {
            Ok(Poll::Ready(())) => Poll::Ready(None),
            Ok(Poll::Pending) => Poll::Pending,
            Err(panic) => Poll::Ready(Some(match panic.downcast::<String>() {
                Ok(message) => *message,
                Err(panic) => format!("{:?}", panic.downcast_ref::<&str>()),
            })),
        },
    )
    .await
}

/// Asserts that each piece of work fails with the given [`redhaven_tenantry::Error`].
macro_rules! assert_stopped {
    ($error:pat, [$($work:expr),* $(,)?]) => {
        $(
            let error = $work.await.err().expect(concat!(stringify!($work), " wasn't stopped"));
            assert!(
                matches!(error.downcast_ref::<redhaven_tenantry::Error>(), Some($error)),
                "{}: {error}",
                stringify!($work)
            );
        )*
    };
}
pub(crate) use assert_stopped;
