//! Multi-tenancy for Laravel for Rust.
//!
//! [`run`] runs work as a tenant, such as the rest of a request. The tenant's data can live in the
//! application's database, in a database of its own, or in both:
//!
//! - **One database.** Tenant rows share tables and carry a `tenant_id`. Name those tables with
//!   [`TenantryServiceProvider::tenant_table`], and filter queries with [`scope`]. A query on a
//!   tenant table that doesn't filter on the current tenant's `tenant_id` fails before it reaches
//!   the database.
//!   A [`TenantTable`] gives the column another name. A [`TenantModel`] gives its table, sets
//!   its tenant on create, and has the query of the current tenant. A handler takes [`Ours`]
//!   for a tenant model that a route parameter names.
//! - **A database for each tenant.** Describe the databases with
//!   [`TenantryServiceProvider::tenant_database`]. In [`run`], the tenant's database is the
//!   default connection, and [`migrate`] builds it.
//!
//! [`central`] runs work that spans tenants.
//!
//! [`TenantryServiceProvider::identify`] finds the tenant of each request, and [`tenants`] holds the
//! tenants that the application knows.

#![warn(
    missing_docs,
    unreachable_pub,
    clippy::allow_attributes,
    clippy::dbg_macro,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::let_underscore_must_use,
    clippy::panic,
    clippy::print_stderr,
    clippy::print_stdout,
    clippy::todo,
    clippy::unimplemented,
    clippy::unwrap_used
)]

mod binding;
mod commands;
mod database;
mod guard;
mod host;
mod identify;
pub mod impersonation;
mod key;
mod migrator;
mod model;
mod registry;
mod stub;
mod tables;
mod tenant;

use std::num::NonZeroU32;
use std::panic::Location;
use std::sync::Arc;

use laravel::config::app::Environment;
use laravel::config::database::ConnectionConfig;
use laravel::config::{Config, Env};
use laravel::container::{Container, Registrar};
use laravel::db::DatabaseManager;
use laravel::errors::Status;
use laravel::foundation::ServiceProvider;

pub use self::binding::Ours;
use self::database::Database;
pub use self::guard::{TenantCondition, TenantTable};
use self::identify::{By, Stored};
pub use self::identify::{Resolver, by, require_central, require_tenant, throttle};
pub use self::key::TenantKey;
pub use self::migrator::{TenantMigrations, tenant_migrations};
pub use self::model::{TenantHooks, TenantModel, TenantScope, hooks, tenant_model};
use self::registry::TenantRows;
pub use self::registry::{
    TenantCreated, TenantDeleted, TenantUpdated, in_tenant, migrate, run, tenant,
};
pub use self::tenant::{
    Tenant, TenantEntered, TenantId, TenantLeft, central, channel, id, is, key, path, scope, spawn,
};

/// The tenants that the application knows. They live in the `tenants` and `domains` tables of
/// the application's own database, which Tenantry's migration creates.
pub mod tenants {
    pub use crate::registry::{
        Create, add_domain, all, create, delete, down, find, find_or_fail, for_domain,
        remove_domain, up, update,
    };
}

#[doc(hidden)]
pub mod __private {
    pub use inventory;

    pub use crate::model::TenantModelEntry;
}

laravel::db::migrations!(fn registry_migrations = "database/migrations");

/// Sets up tenancy for an application.
///
/// ```no_run
/// use laravel::Application;
/// use redhaven_tenantry::TenantryServiceProvider;
///
/// Application::configure().with_providers(|providers| {
///     providers.add(TenantryServiceProvider::new().tenant_table("projects"));
/// });
/// ```
#[derive(Default)]
pub struct TenantryServiceProvider {
    tenancy: Tenancy,
    connection_before_tenant_database: Option<database::Resolver>,
    any_host: bool,
}

#[derive(Clone, Default)]
struct Tenancy {
    tables: Vec<TenantTable>,
    rows: Vec<TenantRows>,
    database: Option<Database>,
    seeders: commands::Seeders,
    resolvers: Vec<Arc<dyn Stored>>,
    central_domains: Option<Vec<host::Host>>,
}

impl Tenancy {
    fn keeps_tenants(&self) -> bool {
        !self.resolvers.is_empty() || self.database.is_some()
    }
}

impl TenantryServiceProvider {
    /// A provider with no tenant tables, no tenant database, and no resolvers. Its methods add
    /// them.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `table` as a table of the application's database whose rows belong to a tenant
    /// through a `tenant_id` column.
    ///
    /// A statement on the table must then compare `tenant_id` with the current tenant's ID, as
    /// [`scope`] does, and an insert must set it. A statement that doesn't fails with an [`Error`]
    /// before it reaches the database, unless it runs in [`central`]. An update or delete of one
    /// row by its `id` also passes, because that is how a model saves and deletes itself.
    ///
    /// The guard reads the ID that [`scope`] writes into the SQL. The SQL doesn't hold a bound
    /// value, so a condition with one passes, whatever tenant it names.
    ///
    /// [`TenantTable::tenant_key`] gives the table [tenant keys](TenantKey). Then a statement by
    /// its key passes only for a key of the current tenant as text, and an update that sets the
    /// key is stopped.
    ///
    /// [`tenants::delete`] deletes the tenant's rows of the table, on the application's
    /// connection. It reads the type of the tenant column from the database, and skips a table
    /// that the connection doesn't have.
    ///
    /// A package names its own tenant tables through the crate `redhaven-tenant-contract`. The guard doesn't
    /// check them, and [`tenants::delete`] deletes their rows after the rows of the provider's
    /// tables. A table that the provider names keeps the provider's column.
    ///
    /// [`TenantTable::join`] names the join table of a `belongs_to_many` between two models with
    /// tenant keys. It has no tenant column, so a statement on it passes by a key of the current
    /// tenant, and [`tenants::delete`] deletes each row with a key of the tenant. Name it after
    /// its models, so that the delete reaches it first.
    ///
    /// A [`TenantTable`] names other columns:
    ///
    /// ```
    /// use redhaven_tenantry::{TenantTable, TenantryServiceProvider};
    ///
    /// TenantryServiceProvider::new()
    ///     .tenant_table("projects")
    ///     .tenant_table(TenantTable::new("documents").column("team_id").key("uuid"))
    ///     .tenant_table(TenantTable::join("label_ticket", ["label_id", "ticket_id"]));
    /// ```
    #[must_use]
    pub fn tenant_table(self, table: impl Into<TenantTable>) -> Self {
        self.with_rows(table.into(), None, None)
    }

    /// Marks the table of the [tenant model](TenantModel) `M` as a tenant table, with the model's
    /// tenant column and key, as [`tenant_table`](Self::tenant_table) does.
    ///
    /// [`tenants::delete`] deletes the tenant's rows of the table, on the model's connection. The
    /// type of the model's tenant column says which IDs have rows.
    ///
    /// ```no_run
    /// use laravel::model::model;
    /// use redhaven_tenantry::TenantryServiceProvider;
    ///
    /// #[redhaven_tenantry::tenant_model(column = team_id)]
    /// #[model]
    /// pub struct Document {
    ///     #[key]
    ///     pub uuid: String,
    ///     pub team_id: i64,
    /// }
    ///
    /// TenantryServiceProvider::new().tenant_model::<Document>();
    /// ```
    ///
    /// The guard checks only the tables that the provider names. Each statement on the table of a
    /// tenant model that it doesn't name fails with [`Error::UnnamedTenantModel`], in [`central`]
    /// too. A statement that changes the schema, such as a migration's, still runs.
    ///
    /// A model whose key is a [`TenantKey`] gets a table with tenant keys, as
    /// [`TenantTable::tenant_key`] gives. Then its `find`, `refresh`, save, `delete`, and
    /// `update_values` by its key pass in its tenant, and fail with [`Error::OtherTenant`] in
    /// another.
    #[must_use]
    pub fn tenant_model<M: TenantModel>(self) -> Self {
        let table = TenantTable::new(M::META.table)
            .column(M::COLUMN.name())
            .key(M::META.key.name());
        let table = if key::is_a_tenant_key::<M::Key>() {
            table.tenant_key()
        } else {
            table
        };
        self.with_rows(table, M::META.connection, Some(TenantId::is_a::<M::Value>))
    }

    fn with_rows(
        mut self,
        table: TenantTable,
        connection: Option<&'static str>,
        takes: Option<fn(&TenantId) -> bool>,
    ) -> Self {
        self.tenancy
            .rows
            .push(TenantRows::of(&table, connection, takes));
        self.tenancy.tables.push(table);
        self
    }

    /// Finds the tenant of each request in the `web` and `api` groups, and runs the request as
    /// that tenant. [`by`] has the resolvers.
    ///
    /// ```no_run
    /// use redhaven_tenantry::{TenantryServiceProvider, by};
    ///
    /// TenantryServiceProvider::new()
    ///     .identify(by::domain())
    ///     .identify(by::header("X-Tenant"));
    /// ```
    ///
    /// The resolvers run in the order of the calls, and the first one that finds a tenant wins.
    /// A request that names a tenant that doesn't exist gets a 404. A request that names no
    /// tenant runs in [`central`], so put [`require_tenant`] on the routes of the tenants.
    ///
    /// The central domains serve the application itself. They are the host of `APP_URL`, or the
    /// hosts in `CENTRAL_DOMAINS`, with commas between them.
    ///
    /// A session stays with the tenant that started it. With a resolver that reads the host,
    /// the application trusts every host, because a host without a tenant gets a 404.
    #[must_use]
    pub fn identify(mut self, resolver: impl Resolver) -> Self {
        self.any_host |= By::reads_host(&resolver);
        self.tenancy.resolvers.push(Arc::new(resolver));
        self
    }

    /// Gives each tenant a database of its own, which `migrations` build.
    ///
    /// ```ignore
    /// use redhaven_tenantry::TenantryServiceProvider;
    ///
    /// redhaven_tenantry::tenant_migrations!(fn tenant_migrations = "database/migrations/tenant");
    ///
    /// TenantryServiceProvider::new().tenant_database(tenant_migrations());
    /// ```
    ///
    /// [`tenant_migrations!`] makes the migrations from the files of a folder.
    /// `tenants:make-migration` writes a new migration in that folder.
    ///
    /// A tenant uses the application's own connection, with the database `tenant_` and its ID,
    /// such as `tenant_acme`. `TENANT_DATABASE_PREFIX` replaces `tenant_`. One process opens as
    /// many connections to a tenant's database as to the application's own, unless
    /// `TENANT_DATABASE_MAX_CONNECTIONS` gives another number. The application's connection must
    /// be a URL, as `DATABASE_URL` is. For another connection, call
    /// [`tenant_connection`](Self::tenant_connection).
    ///
    /// The tenant's connection has the application's account, which opens the database of each
    /// tenant. So on MySQL and MariaDB, raw SQL on it reaches another tenant's database by its
    /// name, as in `tenant_globex.notes`. A `tenant_connection` with an account for each tenant
    /// closes that. A statement that moves a tenant's connection to another database fails with
    /// [`Error::MovesConnection`]: `use` on MySQL and MariaDB, and `attach` on SQLite.
    ///
    /// [`tenants::create`] creates and migrates the database of a new tenant.
    ///
    /// In [`run`], the tenant's database is the default connection. So a [tenant model](TenantModel)
    /// in the application's database names the application's connection, as in
    /// `#[model(connection = "postgres")]`.
    ///
    /// A model of a tenant's database belongs to the `run` that read it, because it keeps the
    /// connection that read it. In the `run` of another tenant, each of its statements fails with
    /// [`Error::OtherTenantDatabase`].
    #[must_use]
    pub fn tenant_database(mut self, migrations: TenantMigrations) -> Self {
        self.tenancy.database = Some(Database {
            migrations,
            connection: self.connection_before_tenant_database.take(),
            prefix: "tenant_".to_owned(),
            max_connections: None,
            deleted: Arc::default(),
        });
        self
    }

    /// Replaces the connection that [`tenant_database`](Self::tenant_database) gives a tenant,
    /// for a tenant whose database is on another server or has its own credentials.
    ///
    /// ```ignore
    /// TenantryServiceProvider::new()
    ///     .tenant_database(tenant_migrations())
    ///     .tenant_connection(|tenant| {
    ///         let host: String = tenant.get("database_host").unwrap_or("db".to_owned());
    ///         ConnectionConfig::new(format!("postgres://app@{host}/tenant_{}", tenant.id))
    ///     });
    /// ```
    ///
    /// `connection` runs once for each tenant, when the tenant's database is first used. The
    /// tenant must be in the `tenants` table.
    ///
    /// An account for each tenant, with rights on the tenant's database alone, keeps raw SQL on
    /// the tenant's connection out of the other tenants' databases.
    #[must_use]
    pub fn tenant_connection(
        mut self,
        connection: impl Fn(&Tenant) -> ConnectionConfig + Send + Sync + 'static,
    ) -> Self {
        let connection: database::Resolver = Arc::new(connection);
        match &mut self.tenancy.database {
            Some(database) => database.connection = Some(connection),
            None => self.connection_before_tenant_database = Some(connection),
        }
        self
    }

    /// Gives `tenants:seed` a seeder to run as each tenant, under `name`.
    ///
    /// ```no_run
    /// use laravel::db::seeder;
    /// use redhaven_tenantry::TenantryServiceProvider;
    ///
    /// #[seeder]
    /// async fn database() -> laravel::Result<()> {
    ///     roles().await
    /// }
    ///
    /// #[seeder]
    /// async fn roles() -> laravel::Result<()> {
    ///     Ok(())
    /// }
    ///
    /// TenantryServiceProvider::new()
    ///     .tenant_seeder("database", database)
    ///     .tenant_seeder("roles", roles);
    /// ```
    ///
    /// `tenants:seed roles` runs `roles` as each tenant. Without a name, `tenants:seed` runs the
    /// seeder of the first call, which is `database` here. Of two seeders with one name, the
    /// first runs.
    ///
    /// A seeder is an async function without parameters that returns `laravel::Result<()>`, such
    /// as a function with `#[seeder]`. Each tenant gets one transaction, so a seeder that fails
    /// leaves no row in that tenant.
    ///
    /// `db:seed` runs a seeder once, however many seeders call it. `tenants:seed` runs it once
    /// for each call.
    #[must_use]
    pub fn tenant_seeder<S>(
        mut self,
        name: impl Into<String>,
        seeder: impl Fn() -> S + Send + Sync + 'static,
    ) -> Self
    where
        S: Future<Output = laravel::Result<()>> + Send + 'static,
    {
        self.tenancy.seeders.add(name.into(), seeder);
        self
    }
}

impl ServiceProvider for TenantryServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        tenant::stop_on_a_second_tenancy_package();
        let mut tenancy = self.tenancy.clone();
        tenancy.rows = TenantRows::with_the_tables_of_packages(tenancy.rows);
        if let Some(domains) = env.get::<host::CentralDomains>("CENTRAL_DOMAINS") {
            tenancy.central_domains = Some(domains.0);
        }
        if let Some(database) = &mut tenancy.database {
            if let Some(prefix) = env.get("TENANT_DATABASE_PREFIX") {
                database.prefix = prefix;
            }
            let max_connections = env.get::<NonZeroU32>("TENANT_DATABASE_MAX_CONNECTIONS");
            database.max_connections = max_connections.map(NonZeroU32::get);
            keep_central(config);
        }
        config.set(tenancy);
    }

    fn register(&self, app: &mut Registrar) {
        let identifies = !self.tenancy.resolvers.is_empty();
        if self.tenancy.keeps_tenants() {
            app.migrations().add(registry_migrations());
            app.commands().add::<commands::List>();
            app.commands().add::<commands::Seed>();
            app.commands().add::<commands::Down>();
            app.commands().add::<commands::Up>();
        }
        if self.tenancy.database.is_some() {
            app.commands().add::<commands::Migrate>();
            app.commands().add::<commands::MakeMigration>();
        }
        if identifies {
            let middleware = app.middleware();
            if self.any_host {
                middleware.trust_hosts(["*"]);
            }
            middleware.web(|web| {
                web.prepend(identify::identify)
                    .append(identify::keep_sessions_apart);
            });
            middleware.api(|api| {
                api.prepend(identify::identify);
            });
        }
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        if let Some(database) = &self.tenancy.database {
            let deleted = Arc::clone(&database.deleted);
            app.resolve::<DatabaseManager>()
                .await?
                .before_executing(move |query| {
                    guard::check_connection(query)?;
                    guard::keep_the_database(query)?;
                    database::check_deleted(&deleted, query)
                });
        }
        if let Some(guard) = guard::of(self.tenancy.tables.clone()) {
            app.resolve::<DatabaseManager>()
                .await?
                .before_executing(move |query| guard::check(&guard, query));
        }
        let config = laravel::config();
        let keeps_tenants = config.get::<Tenancy>().is_some_and(Tenancy::keeps_tenants);
        if keeps_tenants {
            let entries = registry::entries();
            tables::check_the_names(&entries)?;
            if config.app.env != Environment::Testing {
                tables::record_at_boot(entries).await;
            }
        }

        Ok(())
    }
}

fn keep_central(config: &mut Config) {
    use laravel::config::queue::{ConnectionConfig as Queue, FailedJobs};
    use laravel::config::workflow::StoreConfig as Store;

    let central_connection = || config.database.default.clone();
    for queue in config.queue.connections.values_mut() {
        if let Queue::Database(queue) = queue {
            queue.connection.get_or_insert_with(central_connection);
        }
    }
    if let FailedJobs::Database(failed) = &mut config.queue.failed {
        failed.connection.get_or_insert_with(central_connection);
    }
    config
        .queue
        .batches
        .connection
        .get_or_insert_with(central_connection);
    for store in config.workflow.stores.values_mut() {
        if let Store::Database(store) = store {
            store.connection.get_or_insert_with(central_connection);
        }
    }
}

/// Why tenancy stopped some work.
///
/// A minor release can add a variant, so a `match` on an `Error` needs a `_` arm.
#[derive(Debug, thiserror::Error, Status)]
#[non_exhaustive]
pub enum Error {
    /// [`id`] ran outside [`run`].
    #[error("no tenant is active; run this work in `redhaven_tenantry::run`")]
    NoTenant,
    /// [`id`] asked for a type that the tenant's ID isn't.
    #[error("the tenant ID `{id}` isn't of the requested type")]
    MismatchedId {
        /// The tenant's ID.
        id: TenantId,
    },
    /// A tenant ID can't name a database, or has an upper case letter. The message leaves the ID
    /// out, because it can come from outside the application.
    ///
    /// Text that is no ID names no tenant, so a request gets a 404, as for a tenant that doesn't
    /// exist. A row of `tenants` with such an ID fails each read with a 500.
    #[error("a tenant ID has 1 to 63 lower case letters, digits, `-`, or `_`")]
    #[status(404)]
    InvalidId,
    /// Text isn't a [`TenantKey`]: a tenant's ID, a `.`, and 26 lower case letters and digits.
    /// The message leaves the text out, because it can come from outside the application.
    ///
    /// Text that is no key names no row, so a request gets a 404.
    #[error("a tenant key is a tenant ID, a `.`, and 26 lower case letters and digits")]
    #[status(404)]
    InvalidKey,
    /// No tenant has this ID.
    #[error("the tenant `{id}` doesn't exist")]
    #[status(404)]
    UnknownTenant {
        /// The ID that names no tenant.
        id: TenantId,
    },
    /// A request names a tenant that doesn't exist. The message leaves the name out, because it
    /// comes from outside the application.
    #[error("the request is for a tenant that doesn't exist")]
    #[status(404)]
    Unidentified,
    /// A request is for a tenant that is [down](tenants::down) for maintenance.
    #[error("the tenant is down for maintenance")]
    #[status(503)]
    Down,
    /// Work as a tenant sent a statement to the tenant's database after this process
    /// [deleted](tenants::delete) the tenant. The work started before the delete, and a new
    /// tenant with the same ID can have the database by then, so the statement doesn't run. A
    /// statement on another connection still runs. Work in another process isn't stopped.
    #[error(
        "the work started as the tenant `{id}` before this process deleted it, so it can't reach the \
         tenant's database, which a new tenant with that ID can have; start the work again, in a new \
         request, job, or command"
    )]
    #[status(404)]
    Deleted {
        /// The ID of the deleted tenant.
        id: TenantId,
    },
    /// [`impersonation::finish`] got a token that doesn't exist, that expired, that was used, or
    /// that is for another tenant.
    #[error("the impersonation token isn't valid")]
    #[status(403)]
    InvalidImpersonation,
    /// [`tenants::create`] got the ID of a tenant that exists.
    #[error("the tenant `{id}` already exists")]
    #[status(409)]
    TenantExists {
        /// The ID of the tenant that exists.
        id: TenantId,
    },
    /// [`tenants::create`] or [`tenants::add_domain`] got text that can't be the host of a
    /// request, such as a domain with a port or a space.
    #[error(
        "the domain `{domain}` isn't a host name: labels of 1 to 63 letters, digits, `-`, or `_`, \
         with a `.` between them, and 253 characters at most"
    )]
    #[status(422)]
    InvalidDomain {
        /// The text that isn't a host name.
        domain: String,
    },
    /// [`tenants::create`] or [`tenants::add_domain`] got a central domain, which serves the
    /// application itself.
    #[error("the domain `{domain}` is a central domain, so it can't serve a tenant")]
    #[status(409)]
    CentralDomain {
        /// The central domain.
        domain: String,
    },
    /// [`tenants::remove_domain`] got a domain that doesn't serve the tenant.
    #[error("the domain `{domain}` doesn't serve the tenant")]
    #[status(404)]
    UnknownDomain {
        /// The domain that doesn't serve the tenant.
        domain: String,
    },
    /// [`tenants::create`] or [`tenants::add_domain`] got a domain that serves a tenant.
    #[error("the domain `{domain}` already serves a tenant")]
    #[status(409)]
    DomainTaken {
        /// The domain that already serves a tenant.
        domain: String,
    },
    /// Tenantry reads and replaces the database name in a connection's URL, and the connection
    /// isn't a URL that names a database.
    #[error(
        "the database connection isn't a URL that names a database, such as `DATABASE_URL`; give each tenant its \
         connection with `TenantryServiceProvider::tenant_connection`"
    )]
    NotAUrl,
    /// [`migrate`] ran in an application without a
    /// [tenant database](TenantryServiceProvider::tenant_database).
    #[error(
        "the application has no tenant database; call `TenantryServiceProvider::tenant_database`"
    )]
    NoTenantDatabase,
    /// `tenants:seed` ran in an application without a
    /// [tenant seeder](TenantryServiceProvider::tenant_seeder).
    #[error(
        "the application has no tenant seeder; give it one with `TenantryServiceProvider::tenant_seeder`"
    )]
    NoTenantSeeder,
    /// `tenants:seed` got a name that no [tenant seeder](TenantryServiceProvider::tenant_seeder)
    /// has.
    #[error("no tenant seeder has the name `{name}`; the tenant seeders are {seeders}")]
    UnknownTenantSeeder {
        /// The name that no tenant seeder has.
        name: String,
        /// The names of the tenant seeders, each in backticks, with commas between them.
        seeders: String,
    },
    /// `tenants:make-migration` got a name with a character other than a letter, a digit, or `_`.
    #[error(
        "the migration name `{name}` can only have letters, digits, and `_`, as in `create_notes_table`"
    )]
    InvalidMigrationName {
        /// The name, as the command got it.
        name: String,
    },
    /// `tenants:make-migration` ran with tenant migrations that no [`tenant_migrations!`] made,
    /// so they name no folder.
    #[error(
        "the tenant migrations name no folder; make them with `redhaven_tenantry::tenant_migrations!`, \
         which reads the folder"
    )]
    NoTenantMigrationFolder,
    /// A tenant migration called [`migrate`], [`tenants::create`], [`tenants::delete`], or
    /// [`tenants::up`]. The migrations hold the lock on their tenant's database, and work that
    /// holds one tenant's lock and waits for another could wait for a process that waits for it.
    #[error(
        "a tenant migration can't migrate, create, delete, or bring up a tenant, because the migrations hold the \
         lock on their tenant's database; do that work after the migrations"
    )]
    MigratesInMigration,
    /// `redhaven_tenant_contract::hold` ran outside a transaction. It belongs last in the transaction that
    /// wrote the tenant's rows, on the connection that wrote them.
    #[error(
        "`redhaven_tenant_contract::hold` ran outside a transaction; call it last in the transaction that wrote the \
         tenant's rows, just before its commit, on the connection that wrote them"
    )]
    HoldOutsideATransaction,
    /// On PostgreSQL, [`tenants::delete`] ran inside a transaction at another level than READ
    /// COMMITTED. At REPEATABLE READ, its deletes would read the tenant's rows as they were before
    /// its wait for the gate, and miss what work of the tenant committed during that wait. It
    /// refuses before it changes anything.
    #[error(
        "the delete of the tenant `{id}` runs inside a transaction at {level}; on PostgreSQL it runs at READ \
         COMMITTED, so that each of its deletes sees what work of the tenant committed while it waited. Call \
         `delete` outside the transaction, or begin the transaction at READ COMMITTED."
    )]
    #[status(409)]
    DeleteNeedsReadCommitted {
        /// The ID of the tenant.
        id: TenantId,
        /// The level of the transaction, such as `REPEATABLE READ`.
        level: String,
    },
    /// A tenant has a row in `tenants` and no gate in `tenant_gates`. [`tenants::create`] writes
    /// both, and the migration that creates the table gives each tenant its gate. So only code
    /// that inserts a `tenants` row by hand, such as a seeder or a fixture, leaves such a tenant.
    /// `redhaven_tenant_contract::hold` reports it and gives `Later`, and [`tenants::delete`] returns it
    /// before it changes anything.
    #[error(
        "the tenant `{id}` has no row in `tenant_gates`; code that inserts a `tenants` row by hand, such as a \
         seeder or a fixture, inserts its gate too: a row of `tenant_gates` with the same `id` and \
         `generation`, as `tenants::create` writes"
    )]
    NoGate {
        /// The ID of the tenant without a gate.
        id: TenantId,
    },
    /// [`tenants::delete`] read a tenant table in `tenant_tables` on a connection that this
    /// process doesn't have. A release of the application named the table there, so the tenant
    /// can have rows there, and this process can't reach them. The delete refuses, so it leaves no
    /// row. When the first read of the list finds the entry, the tenant stays whole. When the read
    /// at the end of the transaction finds it, the run fails, and the tenant stays down.
    #[error(
        "the tenant `{id}` stays: a release of this application named the tenant table `{table}` on the \
         connection `{connection}`, which this process doesn't have; delete the tenant from a process that has \
         the connection, or configure it here"
    )]
    #[status(409)]
    UnreachableTenantTable {
        /// The ID of the tenant that stays.
        id: TenantId,
        /// The name of the connection that this process doesn't have.
        connection: String,
        /// The tenant table on that connection.
        table: String,
    },
    /// The process hasn't yet recorded the tenant tables of its release in `tenant_tables`. Each
    /// process records them at boot, and a delete of a tenant in any process reads them there. So
    /// until the record commits, the process refuses each statement that isn't a read, on each
    /// connection of its tenant tables. It tries again each second. A statement of a missing list
    /// or database, before the first `migrate`, isn't refused.
    #[error(
        "Tenantry hasn't yet recorded this release's tenant tables in `tenant_tables`, so it doesn't write \
         until it has: {cause}; it tries again each second"
    )]
    #[status(503)]
    Unrecorded {
        /// The error of the last record.
        cause: String,
    },
    /// A tenant table of the release has a name longer than its column in `tenant_tables` holds:
    /// 64 characters for the name of a connection or a column, 255 for a table. The process would
    /// fail to record it at each boot, so it refuses to boot.
    #[error(
        "the {what} `{name}` of a tenant table has {length} characters, and `tenant_tables` holds at \
         most {limit}; give the {what} a name of at most {limit} characters"
    )]
    LongName {
        /// What the name names: `connection`, `table`, or `column`.
        what: &'static str,
        /// The name.
        name: String,
        /// The name's length, in characters.
        length: usize,
        /// The longest name that `tenant_tables` holds.
        limit: usize,
    },
    /// MySQL or MariaDB has `innodb_rollback_on_timeout` ON. `redhaven_tenant_contract::hold` reads the
    /// gate with `NOWAIT`, and a lock that other work holds then rolls back the whole transaction
    /// of the hold, the writes of the application's own before it too. So with one database for
    /// all tenants, the hold refuses each transaction on such a server.
    #[error(
        "the server has `innodb_rollback_on_timeout` ON; Tenantry's hold needs it OFF, its default, \
         because a lock error would roll back the whole transaction"
    )]
    RollsBackOnTimeout,
    /// `redhaven_tenant_contract::list` ran in an application without the `tenants` table, so Tenantry
    /// knows no tenant to list.
    #[error(
        "the application has no `tenants` table, so Tenantry can't list its tenants; give the provider a \
         resolver with `TenantryServiceProvider::identify`, or a tenant database"
    )]
    NoTenantsTable,
    /// [`tenants::up`] found a tenant database without each tenant migration, such as the
    /// database of a [delete](tenants::delete) that failed after its drop. The tenant stays down.
    #[error(
        "the tenant `{id}` stays down, because its database doesn't have each tenant migration; delete the \
         tenant again, or migrate it with `tenants:migrate {id}`"
    )]
    #[status(409)]
    Unmigrated {
        /// The ID of the tenant that stays down.
        id: TenantId,
    },
    /// MySQL or MariaDB gave no lock on a tenant's database to migrate it or to drop it.
    #[error("another process held the lock on the tenant's migrations for a day")]
    MigrationLock,
    /// The server can't name the tenant's database.
    #[error(
        "the database name `{database}` is longer than the server's limit of {limit}; \
         use a shorter tenant ID or a shorter `TENANT_DATABASE_PREFIX`"
    )]
    LongDatabaseName {
        /// The name that is too long.
        database: String,
        /// The length of the longest name that the server keeps.
        limit: usize,
    },
    /// A statement used a tenant table outside both [`run`] and [`central`]. A statement that the
    /// guard can't check fails with [`Error::Unchecked`] instead.
    #[error(
        "the statement {} uses the tenant table `{table}`, but no tenant is active; run it in \
         `redhaven_tenantry::run`, or in `redhaven_tenantry::central`",
        guard::At(.location)
    )]
    Outside {
        /// The tenant table.
        table: String,
        /// Where the statement was built: a line of the application's code, or of the framework for
        /// a function that doesn't pass on its caller, such as a model's `find`.
        location: &'static Location<'static>,
    },
    /// A read, update, or delete of a tenant table had no condition on its tenant column that
    /// the guard reads as the tenant. So did an upsert or a replace that finds its row by a unique
    /// key. The message names what the query has in its place, and the fix for it.
    ///
    /// On a [join table](TenantTable::join), it had no condition that compares one of its keys
    /// with a key of the tenant, and then `column` is the key.
    #[error(
        "the query {} uses the tenant table `{table}` {}",
        guard::At(.location),
        guard::unscoped(*.condition, .column, .location)
    )]
    Unscoped {
        /// The tenant table.
        table: String,
        /// The tenant column of the table, or a key of a join table.
        column: String,
        /// Where the statement was built: a line of the application's code, or of the framework for
        /// a function that doesn't pass on its caller, such as a model's `find`.
        location: &'static Location<'static>,
        /// What the query has in place of the tenant condition.
        condition: TenantCondition,
    },
    /// A read, update, or delete of a tenant table compared its tenant column with the ID of
    /// another tenant, or with a number. A query built in one tenant and run in another does,
    /// because [`scope`] writes the ID of the tenant that it is called in. [`scope`] writes the ID
    /// as text, such as `tenant_id = '7'`.
    ///
    /// On a table with [tenant keys](TenantKey), it compared the key with a key of another tenant,
    /// or an insert in [`run`] wrote one, and then `column` is the key. A model read in one tenant
    /// and saved in another does, and so does a model made by `Deserialize` from a key of another
    /// tenant, or a create with such a key.
    #[error(
        "the query {} compares `{column}` of the tenant table `{table}` with the ID or a key of another \
         tenant, or with a number, or inserts such a key; `scope` writes the tenant that it is called in, as text, so \
         a query built in one tenant and run in another names the first, and a tenant key names the tenant of its \
         row; use a tenant key in the tenant that it names, build the query in the closure of \
         `redhaven_tenantry::run` with `redhaven_tenantry::scope`, or run it in `redhaven_tenantry::central`",
        guard::At(.location)
    )]
    OtherTenant {
        /// The tenant table.
        table: String,
        /// The tenant column of the table, or its key.
        column: String,
        /// Where the statement was built: a line of the application's code, or of the framework for
        /// a function that doesn't pass on its caller, such as a model's `find`.
        location: &'static Location<'static>,
    },
    /// A statement in the [`run`] of one tenant used the connection of another tenant's
    /// [database](TenantryServiceProvider::tenant_database). A model keeps the connection that
    /// read it. So a model read in one tenant's `run`, then saved, deleted, or followed to its
    /// relationships in another tenant's `run`, does.
    ///
    /// A `run` of the model's tenant inside the other `run` uses the model's connection. So
    /// there the model saves. In [`central`], and outside both, the statement passes.
    #[error(
        "the statement {} runs as the tenant `{tenant}`, on the connection of the tenant `{other}`; a model \
         keeps the connection that read it, so a model read in a `run` of `{other}` saves, deletes, and \
         follows its relationships in the database of `{other}`; read the model again in the `run` of \
         `{tenant}`, or work on it in a `run` of `{other}`",
        guard::At(.location)
    )]
    OtherTenantDatabase {
        /// The tenant that the work runs as.
        tenant: TenantId,
        /// The tenant of the connection.
        other: TenantId,
        /// Where the statement was built: a line of the application's code, or of the framework for
        /// a function that doesn't pass on its caller, such as a model's `find`.
        location: &'static Location<'static>,
    },
    /// A statement in the [`run`] of a tenant with a
    /// [database](TenantryServiceProvider::tenant_database) ran on the application's database, as
    /// the default connection. A job that runs at once, on the `sync` queue connection or by
    /// `dispatch_sync`, starts on the application's database, in the tenant of its dispatch.
    ///
    /// The [`in_tenant`] middleware runs the job in the tenant's database. A statement that names
    /// the application's connection passes.
    #[error(
        "the statement {} runs as the tenant `{tenant}`, on the application's database: a job that runs at \
         once, on the `sync` queue connection or by `dispatch_sync`, starts there; give the job the tenant's \
         ID and name the `in_tenant` middleware, or name the application's connection",
        guard::At(.location)
    )]
    LostTenantDatabase {
        /// The tenant that the work runs as.
        tenant: TenantId,
        /// Where the statement was built: a line of the application's code, or of the framework for
        /// a function that doesn't pass on its caller, such as a model's `find`.
        location: &'static Location<'static>,
    },
    /// An insert into a tenant table didn't set its tenant column.
    ///
    /// On a table with [tenant keys](TenantKey), an insert in [`run`] didn't set the key, and then
    /// `column` is the key. The guard reads the key in the SQL, so the database can't give it. An
    /// insert into a [join table](TenantTable::join) sets each of its keys.
    #[error(
        "the insert {} into the tenant table `{table}` sets no `{column}`; create the row with `create!` of a \
         tenant model, which sets it, or set it in the insert: the tenant column to the tenant's ID, which \
         `redhaven_tenantry::id` returns, and a tenant key to a key of the tenant, which `TenantKey::of` returns",
        guard::At(.location)
    )]
    UnscopedInsert {
        /// The tenant table.
        table: String,
        /// The tenant column of the table, or its key.
        column: String,
        /// Where the statement was built: a line of the application's code, or of the framework for
        /// a function that doesn't pass on its caller, such as a model's `find`.
        location: &'static Location<'static>,
    },
    /// An update of a tenant table, or the update of an upsert, set its tenant column. That can
    /// move rows to another tenant. A model's save writes only the columns that changed, so a save
    /// that keeps the tenant passes.
    ///
    /// On a table with [tenant keys](TenantKey), it set the key, and then `column` is the key. A key
    /// names its tenant, so a new key can move the row to another tenant.
    #[error(
        "the statement {} sets `{column}` of the tenant table `{table}` in an update, which can move \
         rows to another tenant; leave `{column}` out of the update, or move the rows in `redhaven_tenantry::central`",
        guard::At(.location)
    )]
    MovesRows {
        /// The tenant table.
        table: String,
        /// The tenant column of the table, or its key.
        column: String,
        /// Where the statement was built: a line of the application's code, or of the framework for
        /// a function that doesn't pass on its caller, such as a model's `find`.
        location: &'static Location<'static>,
    },
    /// A statement on a tenant table can't be checked for a tenant, such as a `truncate`. It fails
    /// in [`run`], and outside both [`run`] and [`central`].
    ///
    /// On a table with [tenant keys](TenantKey), an insert in [`run`] of the rows of a query is
    /// such a statement, as `insert into boards (..) select ..`. The guard reads the key of each
    /// row in the SQL, and a query makes its keys in the database.
    ///
    /// A `table` of a tenant table in a query is such a statement too, as `.. union table boards`.
    /// Write it as a `select` with the tenant condition.
    ///
    /// In [`run`], a statement that can run SQL from a text is such a statement too, whatever its
    /// text names, as a `do` block on PostgreSQL, or `prepare` on MySQL and MariaDB. The SQL that
    /// it runs can reach each tenant table. Then `table` is the tenant table that its text names,
    /// or else the first that the provider names.
    #[error(
        "the statement {} on the tenant table `{table}` can't be checked for a tenant; run it in \
         `redhaven_tenantry::central`",
        guard::At(.location)
    )]
    Unchecked {
        /// The tenant table.
        table: String,
        /// Where the statement was built: a line of the application's code, or of the framework for
        /// a function that doesn't pass on its caller, such as a model's `find`.
        location: &'static Location<'static>,
    },
    /// A statement used the table of a [tenant model](TenantModel) that the provider doesn't name
    /// with [`TenantryServiceProvider::tenant_model`], so no guard checks the table. The statement
    /// fails in [`run`], in [`central`], and outside both.
    #[error(
        "the statement {} uses `{table}`, the table of the tenant model `{model}`, which the provider \
         doesn't name, so no guard checks it; add `.tenant_model::<{model}>()` to the `TenantryServiceProvider`",
        guard::At(.location)
    )]
    UnnamedTenantModel {
        /// The tenant model. Of two tenant models of one table, the first by name.
        model: &'static str,
        /// The model's table.
        table: String,
        /// Where the statement was built: a line of the application's code, or of the framework for
        /// a function that doesn't pass on its caller, such as a model's `find`.
        location: &'static Location<'static>,
    },
    /// A statement on a tenant's connection moves it to another database: `use` on MySQL and
    /// MariaDB, or `attach` on SQLite. The pool keeps the connection, so the tenant's later work
    /// on it would reach that database. The statement fails in [`run`], in [`central`], and
    /// outside both.
    #[error(
        "the statement {} moves `{connection}`, the connection of a tenant's database, to another database, and \
         the tenant's later work on the connection would reach that database; open a connection of its own to the \
         other database, with `laravel::db::manager().connect`",
        guard::At(.location)
    )]
    MovesConnection {
        /// The tenant's connection, such as `tenant_acme`.
        connection: String,
        /// Where the statement was built: a line of the application's code, or of the framework for
        /// a function that doesn't pass on its caller, such as a model's `find`.
        location: &'static Location<'static>,
    },
}
