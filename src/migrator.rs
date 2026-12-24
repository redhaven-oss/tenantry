//! The tenant migrations, and the migrator that runs them on a tenant's database.
//!
//! A tenant's database holds what the framework's own migrator writes: the same `migrations`
//! table, with the same rows. `tests/migrator.rs` compares the two.

use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;

use laravel::db::{self, Connection, Driver, Transaction};
pub use redhaven_tenantry_macros::tenant_migrations;

/// The tenant migrations of an application, which build the database of each tenant.
///
/// [`tenant_migrations!`] makes them from the files of a folder, and
/// [`TenantryServiceProvider::tenant_database`](crate::TenantryServiceProvider::tenant_database)
/// takes them.
///
/// [`migrate`](crate::migrate) runs the pending ones in the order of their names. It records each
/// one in the `migrations` table of the tenant's database, as the framework's `migrate` command
/// does in the application's database. One run gives its migrations one batch number, which is
/// one higher than the last run's.
///
/// `tenants:make-migration` writes a new tenant migration in the folder that
/// [`tenant_migrations!`] read.
#[derive(Clone, Debug, Default)]
pub struct TenantMigrations {
    migrations: Vec<Migration>,
    folder: Option<&'static str>,
}

#[derive(Clone, Copy, Debug)]
struct Migration {
    name: &'static str,
    step: Step,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    InTransaction(InTransaction),
    OnConnection(OnConnection),
}

type InTransaction = for<'a, 'b> fn(&'a mut Transaction<'b>) -> Migrating<'a>;
type OnConnection = for<'a> fn(&'a Connection) -> Migrating<'a>;
type Migrating<'a> = Pin<Box<dyn Future<Output = laravel::Result<()>> + Send + 'a>>;

impl TenantMigrations {
    /// Adds the migrations of another set, such as the tenant migrations of a package.
    ///
    /// The set keeps its own folder for `tenants:make-migration`. A set without a folder takes the
    /// folder of the other set.
    ///
    /// ```
    /// use redhaven_tenantry::TenantMigrations;
    ///
    /// let mut migrations = TenantMigrations::default();
    /// migrations.add(TenantMigrations::default());
    /// ```
    pub fn add(&mut self, migrations: Self) -> &mut Self {
        self.migrations.extend(migrations.migrations);
        self.folder = self.folder.or(migrations.folder);
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub fn __folder(mut self, folder: &'static str) -> Self {
        self.folder = Some(folder);
        self
    }

    pub(crate) fn folder(&self) -> Option<&'static str> {
        self.folder
    }

    #[doc(hidden)]
    #[must_use]
    pub fn __in_transaction(mut self, name: &'static str, migrate: InTransaction) -> Self {
        let step = Step::InTransaction(migrate);
        self.migrations.push(Migration { name, step });
        self
    }

    #[doc(hidden)]
    #[must_use]
    pub fn __on_connection(mut self, name: &'static str, migrate: OnConnection) -> Self {
        let step = Step::OnConnection(migrate);
        self.migrations.push(Migration { name, step });
        self
    }

    fn not_in(&self, ran: &[(String, i64)]) -> Vec<Migration> {
        let ran: BTreeSet<&str> = ran.iter().map(|(name, _)| name.as_str()).collect();
        let in_name_order_and_the_last_of_a_name: BTreeMap<&str, Migration> = self
            .migrations
            .iter()
            .map(|migration| (migration.name, *migration))
            .collect();

        in_name_order_and_the_last_of_a_name
            .into_values()
            .filter(|migration| !ran.contains(migration.name))
            .collect()
    }
}

pub(crate) async fn migrate(
    connection: &Connection,
    migrations: &TenantMigrations,
) -> laravel::Result<usize> {
    if !connection.schema().has_table("migrations").await? {
        let as_the_framework_creates_it = connection.schema().create("migrations", |table| {
            table.increments("id");
            table.string("migration");
            table.integer("batch");
        });
        as_the_framework_creates_it.await?;
    }
    let ran = ran(connection).await?;
    let pending = migrations.not_in(&ran);
    let last_batch = ran.iter().map(|(_, batch)| *batch).max().unwrap_or(0);
    for migration in &pending {
        run_in_batch(connection, *migration, last_batch + 1).await?;
    }

    Ok(pending.len())
}

pub(crate) async fn pending(
    connection: &Connection,
    migrations: &TenantMigrations,
) -> laravel::Result<Vec<&'static str>> {
    let ran = ran(connection).await?;
    let pending = migrations.not_in(&ran);

    Ok(pending.iter().map(|migration| migration.name).collect())
}

async fn ran(connection: &Connection) -> laravel::Result<Vec<(String, i64)>> {
    if !connection.schema().has_table("migrations").await? {
        return Ok(Vec::new());
    }

    connection
        .query("SELECT migration, batch FROM migrations ORDER BY batch, migration")
        .use_write_connection()
        .select_as()
        .await
}

async fn run_in_batch(
    connection: &Connection,
    migration: Migration,
    batch: i64,
) -> laravel::Result<()> {
    let name = migration.name;
    let ran = match migration.step {
        Step::InTransaction(migrate) => {
            let both_commit_together = async |tx: &mut Transaction<'_>| {
                migrate(tx).await?;
                record(tx, name, batch).await
            };
            if connection.driver() == Driver::Sqlite {
                let a_rebuilt_table_keeps_the_rows_that_refer_to_it = connection.schema();
                a_rebuilt_table_keeps_the_rows_that_refer_to_it
                    .without_foreign_key_constraints(both_commit_together)
                    .await
            } else {
                connection.transaction(both_commit_together).await
            }
        }
        Step::OnConnection(migrate) => match migrate(connection).await {
            Ok(()) => {
                let in_a_transaction_of_its_own =
                    async |tx: &mut Transaction<'_>| record(tx, name, batch).await;
                connection.transaction(in_a_transaction_of_its_own).await
            }
            failed => failed,
        },
    };

    ran.map_err(|error| error.context(format!("migration `{name}` failed")))
}

async fn record(tx: &mut Transaction<'_>, name: &str, batch: i64) -> laravel::Result<()> {
    db::query!(
        tx,
        "INSERT INTO migrations (migration, batch) VALUES ({name}, {batch})"
    )
    .insert()
    .await?;

    Ok(())
}
