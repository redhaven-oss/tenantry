//! The tenant tables that packages submit to `redhaven-tenant-contract`. Each submit is in the whole test
//! binary, so they are in a file of their own.

mod common;

use common::{assert_stopped, statements, tenant_id};
use laravel::db::{self, col, values};
use laravel::testing::prelude::*;
use laravel::{event, storage};
use redhaven_tenant_contract::TenantTable;
use redhaven_tenantry::{Error, TenantDeleted, TenantryServiceProvider, by, central, run, tenants};

redhaven_tenant_contract::tenant_table!(TenantTable::new("package_rows", "tenant_id"));
redhaven_tenant_contract::tenant_table!(TenantTable::new("package_rows", "tenant_id"));
redhaven_tenant_contract::tenant_table!(TenantTable::new("package_events", "owner_id"));
redhaven_tenant_contract::tenant_table!(TenantTable::new("package_missing", "tenant_id"));
redhaven_tenant_contract::tenant_table!(TenantTable::new("shared_rows", "package_column"));

laravel::db::migrations!(fn package_migrations = "tests/migrations/packages");

/// An application in one database. Its own tenant tables are `package_notes`, whose rows refer to
/// rows of the package table `package_rows`, and `shared_rows`, which a package names too, with a
/// column that the table doesn't have.
fn with_package_tables() -> Application {
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .tenant_table("package_notes")
        .tenant_table("shared_rows");
    common::configure()
        .with_migrations(package_migrations())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// Writes a row of each table for the current tenant, with its ID as the body. The note refers to
/// the row of `package_rows`.
async fn write_rows() -> laravel::Result<()> {
    let tenant: String = redhaven_tenantry::id()?;
    let row = values! { tenant_id: &tenant, body: &tenant };
    db::table("package_rows").insert(row).await?;
    let event = values! { owner_id: &tenant, body: &tenant };
    db::table("package_events").insert(event).await?;
    let package_row: i64 = db::table("package_rows")
        .filter(col("tenant_id").eq(tenant.as_str()))
        .value("id")
        .await?
        .expect("the row of the package");
    let shared = values! { tenant_id: &tenant, body: &tenant };
    db::table("shared_rows").insert(shared).await?;
    let note = values! { tenant_id: &tenant, package_row_id: package_row, body: &tenant };
    db::table("package_notes").insert(note).await.map(drop)
}

/// The bodies of each table, of every tenant, in the order of the table names.
async fn bodies() -> laravel::Result<Vec<Vec<String>>> {
    let tables = [
        "package_events",
        "package_notes",
        "package_rows",
        "shared_rows",
    ];
    let mut bodies = Vec::new();
    for table in tables {
        let of_the_table = db::table(table).order_by("body").pluck("body");
        bodies.push(central(|| of_the_table).await?);
    }
    Ok(bodies)
}

async fn two_tenants() -> laravel::Result<()> {
    storage::fake("local")?;
    storage::fake("public")?;
    for id in ["acme", "globex"].map(tenant_id) {
        tenants::create().id(&id).await?;
        run(&id, write_rows).await?;
    }
    Ok(())
}

#[laravel::test(app = with_package_tables)]
async fn delete_removes_the_rows_of_package_tables_of_the_tenant_alone(
    _app: Application,
) -> laravel::Result<()> {
    two_tenants().await?;
    let both = vec!["acme".to_owned(), "globex".to_owned()];
    assert_eq!(bodies().await?, vec![both; 4]);
    let events = event::fake();

    tenants::delete(tenant_id("acme")).await?;

    let globex = vec!["globex".to_owned()];
    assert_eq!(bodies().await?, vec![globex; 4]);
    events.assert_dispatched::<TenantDeleted>();
    tenants::delete(tenant_id("globex")).await?;
    assert_eq!(bodies().await?, vec![Vec::<String>::new(); 4]);
    Ok(())
}

#[laravel::test(app = with_package_tables)]
async fn the_database_refuses_a_package_row_that_a_row_of_the_application_refers_to(
    _app: Application,
) -> laravel::Result<()> {
    two_tenants().await?;

    let refused = central(|| {
        db::table("package_rows")
            .filter(col("tenant_id").eq("acme"))
            .delete()
    });
    assert!(refused.await.is_err(), "the foreign key of `package_notes`");
    Ok(())
}

/// The table of each `delete` statement, in the order that they reach the database. On MySQL and
/// MariaDB, a delete that names an index is `delete tenant_rows from <table> as tenant_rows ...`.
fn deleted_tables(statements: &[String]) -> Vec<String> {
    statements
        .iter()
        .map(|sql| sql.to_ascii_lowercase())
        .filter(|sql| sql.starts_with("delete "))
        .filter_map(|sql| {
            let mut words = sql.split_whitespace();
            words.find(|word| *word == "from")?;
            let table = words.next()?;
            Some(table.trim_matches(['"', '`']).to_owned())
        })
        .collect()
}

#[laravel::test(app = with_package_tables)]
async fn delete_removes_the_rows_of_the_application_first_then_each_package_table_once_by_name(
    _app: Application,
) -> laravel::Result<()> {
    two_tenants().await?;
    let statements = statements();

    tenants::delete(tenant_id("acme")).await?;

    assert_eq!(
        deleted_tables(&statements.lock().unwrap()),
        [
            "shared_rows",
            "package_notes",
            "package_events",
            "package_rows",
            "domains",
            "tenant_impersonations",
            "tenant_gates",
            "tenants",
        ]
    );
    Ok(())
}

#[laravel::test(app = with_package_tables)]
async fn the_guard_checks_no_package_table(_app: Application) -> laravel::Result<()> {
    two_tenants().await?;
    let every_row = || db::table("package_rows").count();

    assert_eq!(run(tenant_id("acme"), every_row).await?, 2);
    assert_eq!(every_row().await?, 2);
    let events = || db::table("package_events").count();
    assert_eq!(run(tenant_id("acme"), events).await?, 2);

    assert_stopped!(
        Error::Unscoped { .. },
        [run(tenant_id("acme"), || db::table("shared_rows").count())]
    );
    assert_stopped!(Error::Outside { .. }, [db::table("shared_rows").count()]);
    Ok(())
}
