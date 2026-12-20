//! The gate of each tenant: its row of `tenant_gates`, beside its row of `tenants`. Only a create
//! and a delete write it. Work that enters a tenant reads its generation there, and a transaction
//! that wrote a tenant's rows asks it last, with `redhaven_tenant::hold`, whether it may commit.
//!
//! A package of this binary submits `orders` twice, once marked as locked first. So each delete of
//! this binary deletes the rows of `orders` right after it locks the gate.

mod common;

use common::{Deployment, Ticket, tenant_id, ticket_migrations};
use laravel::db::{self, Driver, col, values};
use laravel::testing::prelude::*;
use redhaven_tenant::TenantTable;
use redhaven_tenantry::{Error, TenantryServiceProvider, by, central, key, run, tenants};
use serde_json::json;

redhaven_tenant::tenant_table!(TenantTable::new("orders", "tenant_id").locked_first());
redhaven_tenant::tenant_table!(TenantTable::new("orders", "tenant_id"));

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
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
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
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .tenant_model::<Ticket>()
        .tenant_table("replies");
    deployment
        .configure()
        .with_migrations(ticket_migrations())
        .with_migrations(gate_migrations())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create()
}

/// An application of the release before has tenants and no `tenant_gates`. Its `migrate` creates
/// the table and gives each tenant its gate, with the generation of its row, or none.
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
        assert_eq!(gates[2].1, None);
        Ok(())
    };

    deployment.run(deployed(&deployment), test).await
}
