//! Tenantry's migrator beside the framework's own. A tenant's database holds what the framework's
//! migrator writes, so that Tenantry can take the framework's migrator when it is public, with no
//! change to a tenant's database.
//!
//! The framework's `Migrator` is outside its public API, and only this file uses it. If a release
//! of the framework changes it, delete this file or port it. If the rows differ, fix
//! `src/migrator.rs`: the framework's rows are the right ones.

#![expect(
    clippy::duplicate_mod,
    reason = "Tenantry's macro and the framework's each read the same migration files"
)]

mod common;

use std::sync::atomic::{AtomicBool, Ordering};

use common::{Deployment, quoted, tenant_id};
use laravel::config::database::ConnectionConfig;
#[expect(
    clippy::disallowed_types,
    reason = "the test creates a database by hand, as a person does"
)]
use laravel::db::AssertSqlSafe;
use laravel::db::{self, Connection, Driver, values};
use laravel::testing::prelude::*;
use laravel_database::db::migrations::Migrator;
use redhaven_tenantry::{TenantMigrations, TenantryServiceProvider, central, migrate};
use serde_json::json;

redhaven_tenantry::tenant_migrations!(fn of_tenantry = "tests/migrations/parity");
redhaven_tenantry::tenant_migrations!(fn later_of_tenantry = "tests/migrations/parity_later");
laravel::db::migrations!(fn of_the_framework = "tests/migrations/parity");
laravel::db::migrations!(fn later_of_the_framework = "tests/migrations/parity_later");

/// `add_the_first_entry`, which runs in a transaction, fails while this is set.
static THE_ENTRY_FAILS: AtomicBool = AtomicBool::new(false);
/// `add_the_first_tag`, which runs without a transaction, fails while this is set.
static THE_TAG_FAILS: AtomicBool = AtomicBool::new(false);

const ENTRIES: &str = "2026_02_01_000000_create_entries_table";
const TAGS: &str = "2026_02_02_000000_create_tags_table";
const MARKS: &str = "2026_02_02_120000_create_marks_table";
const CACHE: &str = "2026_02_03_000000_create_cache_tables";
const FIRST_ENTRY: &str = "2026_02_04_000000_add_the_first_entry";
const FIRST_TAG: &str = "2026_02_05_000000_add_the_first_tag";
const REPLIES: &str = "2026_02_06_000000_create_replies_table";
const BODY: &str = "2026_02_07_000000_change_entries_body";

/// An application of `deployment` whose tenants get `migrations`.
fn app(deployment: &Deployment, migrations: TenantMigrations) -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(migrations);

    deployment
        .configure()
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create()
}

/// A new, empty database for the framework's migrator.
async fn database_of_the_framework(deployment: &Deployment) -> laravel::Result<Connection> {
    let name = format!("{}framework", deployment.prefix());
    if let Some(server) = deployment.server() {
        let create = format!("CREATE DATABASE {}", quoted(&server, &name));
        server.query(AssertSqlSafe(create)).statement().await?;
        server.close().await;
    }

    db::manager().connect(ConnectionConfig::new(deployment.url(&name)))
}

/// The rows of the `migrations` table of `database`: the ID, the migration, and the batch.
async fn recorded(database: &Connection) -> laravel::Result<Vec<(i64, String, i64)>> {
    database
        .query("SELECT id, migration, batch FROM migrations ORDER BY id")
        .select_as()
        .await
}

/// The columns of the `migrations` table of `database`, as the database describes them.
async fn columns(database: &Connection) -> laravel::Result<Vec<String>> {
    let columns = match database.driver() {
        Driver::Sqlite => "SELECT sql FROM sqlite_master WHERE name = 'migrations'",
        Driver::Postgres => {
            "SELECT CONCAT_WS(' ', column_name, data_type, is_nullable, column_default) \
             FROM information_schema.columns \
             WHERE table_name = 'migrations' AND table_schema = current_schema() \
             ORDER BY ordinal_position"
        }
        Driver::MySql | Driver::MariaDb => {
            "SELECT CAST(CONCAT_WS(' ', column_name, column_type, is_nullable, extra) AS CHAR) \
             FROM information_schema.columns \
             WHERE table_name = 'migrations' AND table_schema = DATABASE() \
             ORDER BY ordinal_position"
        }
    };

    database.query(columns).select_as().await
}

/// The first entries, and the first tags.
async fn firsts(database: &Connection) -> laravel::Result<(Vec<String>, Vec<String>)> {
    let entries = database.query("SELECT body FROM entries").select_as();
    let tags = database.query("SELECT name FROM tags").select_as();

    Ok((entries.await?, tags.await?))
}

fn rows(rows: &[(i64, &str, i64)]) -> Vec<(i64, String, i64)> {
    let row = |(id, migration, batch): &(i64, &str, i64)| (*id, (*migration).to_owned(), *batch);

    rows.iter().map(row).collect()
}

/// Both migrators run the migrations of one folder, each on a database of its own: a migration
/// in a transaction, one without, and one whose `migrate` a macro defines. A run stops at a
/// migration that fails, and the next run takes the rest in a new batch. Then a new migration
/// runs in a batch of its own, though its name sorts before a migration that ran.
#[laravel::test]
async fn tenantry_records_the_rows_of_the_frameworks_migrator() -> laravel::Result<()> {
    let deployment = Deployment::new("parity");
    let acme = tenant_id("acme");
    let first = app(&deployment, of_tenantry());
    let ours = deployment.url(&format!("{}acme", deployment.prefix()));

    let (theirs, mut framework) = deployment
        .run(first.clone(), async |_| {
            let theirs = database_of_the_framework(&deployment).await?;
            let framework = of_the_framework();
            central(|| db::table("tenants").insert(values! { id: "acme", data: &json!({}) }))
                .await?;

            THE_ENTRY_FAILS.store(true, Ordering::Relaxed);
            let failed = migrate(acme.clone()).await.unwrap_err();
            assert!(
                format!("{failed:#}").contains(&format!("migration `{FIRST_ENTRY}` failed")),
                "{failed:#}"
            );
            let migrator = Migrator {
                connection: theirs.clone(),
                migrations: &framework,
            };
            let failed = migrator.migrate(|_| {}).await.unwrap_err();
            assert!(format!("{failed:#}").contains(&format!("migration `{FIRST_ENTRY}` failed")));
            let ours = db::manager().connect(ConnectionConfig::new(ours.clone()))?;
            let the_first_batch = rows(&[(1, ENTRIES, 1), (2, TAGS, 1), (3, CACHE, 1)]);
            assert_eq!(recorded(&ours).await?, the_first_batch);
            assert_eq!(recorded(&theirs).await?, the_first_batch);
            let table = columns(&theirs).await?;
            assert!(table.concat().contains("batch"), "{table:?}");
            assert_eq!(columns(&ours).await?, table);
            assert_eq!(firsts(&ours).await?, (vec![], vec![]));
            assert_eq!(firsts(&theirs).await?, (vec![], vec![]));

            THE_ENTRY_FAILS.store(false, Ordering::Relaxed);
            THE_TAG_FAILS.store(true, Ordering::Relaxed);
            let failed = migrate(acme.clone()).await.unwrap_err();
            assert!(
                format!("{failed:#}").contains(&format!("migration `{FIRST_TAG}` failed")),
                "{failed:#}"
            );
            let failed = migrator.migrate(|_| {}).await.unwrap_err();
            assert!(format!("{failed:#}").contains(&format!("migration `{FIRST_TAG}` failed")));
            let the_second_batch = rows(&[
                (1, ENTRIES, 1),
                (2, TAGS, 1),
                (3, CACHE, 1),
                (4, FIRST_ENTRY, 2),
            ]);
            assert_eq!(recorded(&ours).await?, the_second_batch);
            assert_eq!(recorded(&theirs).await?, the_second_batch);
            assert_eq!(firsts(&ours).await?, (vec!["first".to_owned()], vec![]));
            assert_eq!(firsts(&theirs).await?, (vec!["first".to_owned()], vec![]));

            THE_TAG_FAILS.store(false, Ordering::Relaxed);
            assert_eq!(migrate(acme.clone()).await?, 3);
            assert_eq!(migrator.migrate(|_| {}).await?, 3);
            assert_eq!(migrate(acme.clone()).await?, 0);
            assert_eq!(migrator.migrate(|_| {}).await?, 0);
            // On SQLite, the last migration made the `entries` table again, with foreign keys off.
            let replies = "SELECT count(*) FROM replies";
            assert_eq!(ours.query(replies).scalar::<i64>().await?, Some(1));
            assert_eq!(theirs.query(replies).scalar::<i64>().await?, Some(1));
            ours.close().await;

            Ok((theirs, framework))
        })
        .await?;

    let mut with_a_later_one = of_tenantry();
    with_a_later_one.add(later_of_tenantry());
    framework.add(later_of_the_framework());
    let second = app(&deployment, with_a_later_one);
    second
        .scope(async || {
            assert_eq!(migrate(acme).await?, 1);
            let migrator = Migrator {
                connection: theirs.clone(),
                migrations: &framework,
            };
            assert_eq!(migrator.migrate(|_| {}).await?, 1);

            let ours = db::manager().connect(ConnectionConfig::new(ours))?;
            let the_fourth_batch = rows(&[
                (1, ENTRIES, 1),
                (2, TAGS, 1),
                (3, CACHE, 1),
                (4, FIRST_ENTRY, 2),
                (5, FIRST_TAG, 3),
                (6, REPLIES, 3),
                (7, BODY, 3),
                (8, MARKS, 4),
            ]);
            assert_eq!(recorded(&ours).await?, the_fourth_batch);
            assert_eq!(recorded(&theirs).await?, the_fourth_batch);
            ours.close().await;
            theirs.close().await;

            Ok(())
        })
        .await
}
