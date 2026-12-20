//! The gate of each tenant: its row of `tenant_gates`, beside its row of `tenants`. Only a create
//! and a delete write it. Work that enters a tenant reads its generation there, and a transaction
//! that wrote a tenant's rows asks it last, with `redhaven_tenant::hold`, whether it may commit.
//!
//! A package of this binary submits `orders` twice, once marked as locked first. So each delete of
//! this binary deletes the rows of `orders` right after it locks the gate.

mod common;

use common::{
    Deployment, Note, Ticket, statements, tenant_id, tenant_migrations, ticket_migrations,
};
use laravel::db::{self, Driver, col, values};
use laravel::model::create;
use laravel::testing::prelude::*;
use std::sync::{Arc, Mutex};

use redhaven_tenant::{Current, Id, Reach, TenantTable, Work};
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
        .with_errors(|errors, _| {
            errors.report_all(|error| REPORTED.lock().unwrap().push(format!("{error:#}")));
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// Each error that an application of this binary reported. The tests run at the same moment, so
/// each test reads the errors of its own tenants.
static REPORTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// An application whose tenants each have a database of their own.
fn with_databases() -> Application {
    common::with_provider(TenantryServiceProvider::new().tenant_database(tenant_migrations()))
}

/// An application without the `tenants` table: it names a tenant table, and has neither a
/// resolver nor a database for each tenant.
fn without_the_tenants_table() -> Application {
    common::with_provider(TenantryServiceProvider::new().tenant_table("orders"))
}

/// What `redhaven_tenant::hold` gives last in a transaction, or the text of its error.
async fn hold_last() -> laravel::Result<Result<Reach, String>> {
    db::transaction(async |_| Ok(hold().await)).await
}

async fn hold() -> Result<Reach, String> {
    redhaven_tenant::hold()
        .await
        .map_err(|error| error.to_string())
}

/// Runs `work` with `redhaven_tenant::run` in `current`, and returns what it gave and what the
/// work saw: the tenant's ID, or `central`, and the key of `greeting`.
async fn visit(
    current: Current,
) -> laravel::Result<(Result<Reach, String>, Option<(String, String)>)> {
    let seen = Arc::new(Mutex::new(None));
    let work: Work = Box::pin({
        let seen = Arc::clone(&seen);
        async move {
            let scope = match redhaven_tenant::current() {
                Current::Tenant(id) => id.to_string(),
                Current::Central => "central".to_owned(),
                _ => "outside".to_owned(),
            };
            *seen.lock().unwrap() = Some((scope, key("greeting")));
        }
    });
    let reached = redhaven_tenant::run(current, work).await;

    let seen = seen.lock().unwrap().clone();
    Ok((reached.map_err(|error| error.to_string()), seen))
}

fn in_tenant(id: &str) -> Current {
    Current::Tenant(Id::from(id))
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

#[laravel::test(app = in_one_database)]
async fn hold_gives_yes_in_the_tenant_that_the_work_entered(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    assert_eq!(run(tenant_id("acme"), hold_last).await?, Ok(Reach::Yes));
    Ok(())
}

/// The work entered the tenant before the delete, and holds after it.
#[laravel::test(app = in_one_database)]
async fn hold_gives_gone_for_a_tenant_deleted_since_the_work_entered(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    let held = run(tenant_id("acme"), || async {
        tenants::delete(tenant_id("acme")).await?;
        hold_last().await
    });

    assert_eq!(held.await?, Ok(Reach::Gone));
    Ok(())
}

/// A tenant created again with the same ID has a new generation in its gate. Work that entered
/// the tenant before holds on the gate of another tenant.
#[laravel::test(app = in_one_database)]
async fn hold_gives_gone_for_a_tenant_created_again_since_the_work_entered(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    let first = gates().await?;

    let held = run(tenant_id("acme"), || async {
        tenants::delete(tenant_id("acme")).await?;
        tenants::create().id(tenant_id("acme")).await?;
        hold_last().await
    });

    assert_eq!(held.await?, Ok(Reach::Gone));
    let again = gates().await?;
    assert_ne!(first[0].1, again[0].1, "the same generation");
    assert_eq!(run(tenant_id("acme"), hold_last).await?, Ok(Reach::Yes));
    Ok(())
}

/// In one database, work as an ID that names no tenant still runs, and writes. No delete can
/// remove what it writes before a create, so it commits.
#[laravel::test(app = in_one_database)]
async fn hold_gives_yes_for_an_id_that_names_no_tenant(_app: Application) -> laravel::Result<()> {
    assert_eq!(run(tenant_id("globex"), hold_last).await?, Ok(Reach::Yes));
    Ok(())
}

/// Work that entered an ID with no tenant, before a create of that ID, holds on the gate of a
/// tenant that it didn't enter.
#[laravel::test(app = in_one_database)]
async fn hold_gives_gone_for_a_tenant_created_since_the_work_entered_its_id(
    _app: Application,
) -> laravel::Result<()> {
    let held = run(tenant_id("acme"), || async {
        tenants::create().id(tenant_id("acme")).await?;
        hold_last().await
    });

    assert_eq!(held.await?, Ok(Reach::Gone));
    Ok(())
}

/// Only a change by hand leaves a row of `tenants` without a gate. `hold` never gives `Yes` then,
/// and reports the fix.
#[laravel::test(app = in_one_database)]
async fn hold_gives_later_and_reports_a_committed_tenant_without_a_gate(
    _app: Application,
) -> laravel::Result<()> {
    let by_hand = values! { id: "ungated", data: &json!({}) };
    central(|| db::table("tenants").insert(by_hand)).await?;

    assert_eq!(
        run(tenant_id("ungated"), hold_last).await?,
        Ok(Reach::Later)
    );
    let reported = REPORTED.lock().unwrap().clone();
    let of_ungated: Vec<_> = reported
        .iter()
        .filter(|error| error.contains("`ungated`"))
        .collect();
    assert_eq!(
        of_ungated,
        ["the tenant `ungated` has no row in `tenant_gates`; run `laravel migrate`"]
    );
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn hold_gives_an_error_outside_a_transaction(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    let held = run(tenant_id("acme"), || async { Ok(hold().await) }).await?;

    let error = held.unwrap_err();
    assert!(error.contains("outside a transaction"), "{error}");
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn hold_gives_an_error_outside_each_scope(_app: Application) -> laravel::Result<()> {
    let error = hold_last().await?.unwrap_err();

    assert!(error.contains("no tenant is active"), "{error}");
    Ok(())
}

/// The seam gives `Yes` in central work, and calls no tenancy package there.
#[laravel::test(app = in_one_database)]
async fn hold_gives_yes_in_central_work(_app: Application) -> laravel::Result<()> {
    assert_eq!(central(hold_last).await?, Ok(Reach::Yes));
    Ok(())
}

/// Without the `tenants` table, no delete of a tenant runs, so each transaction may commit.
#[laravel::test(app = without_the_tenants_table)]
async fn hold_gives_yes_without_sql_where_there_is_no_tenants_table(
    _app: Application,
) -> laravel::Result<()> {
    let held = run(tenant_id("acme"), || async {
        let statements = statements();
        let held = hold().await;
        Ok((held, statements.lock().unwrap().clone()))
    });

    let (held, sent) = held.await?;
    assert_eq!(held, Ok(Reach::Yes));
    assert!(sent.is_empty(), "{sent:?}");
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn run_enters_a_tenant_with_the_generation_of_its_gate(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    let generation = gates().await?[0].1.clone().unwrap();

    let (reached, seen) = visit(in_tenant("acme")).await?;

    assert_eq!(reached, Ok(Reach::Yes));
    let greeting = format!("tenant:acme:{generation}:greeting");
    assert_eq!(seen, Some(("acme".to_owned(), greeting)));
    Ok(())
}

/// In one database, work as a tenant needs no row, so work as an ID without a gate runs.
#[laravel::test(app = in_one_database)]
async fn run_runs_work_as_an_id_without_a_gate_in_one_database(
    _app: Application,
) -> laravel::Result<()> {
    let (reached, seen) = visit(in_tenant("globex")).await?;

    assert_eq!(reached, Ok(Reach::Yes));
    let greeting = "tenant:globex:greeting".to_owned();
    assert_eq!(seen, Some(("globex".to_owned(), greeting)));
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn run_runs_central_work_in_central(_app: Application) -> laravel::Result<()> {
    let (reached, seen) = visit(Current::Central).await?;

    assert_eq!(reached, Ok(Reach::Yes));
    assert_eq!(seen, Some(("central".to_owned(), "greeting".to_owned())));
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn run_refuses_work_outside_each_scope(_app: Application) -> laravel::Result<()> {
    let (reached, seen) = visit(Current::Outside).await?;

    let error = reached.unwrap_err();
    assert!(error.contains("no tenant is active"), "{error}");
    assert_eq!(seen, None);
    Ok(())
}

/// Text that isn't a tenant's ID of Tenantry names no tenant.
#[laravel::test(app = in_one_database)]
async fn run_gives_gone_for_an_id_that_tenantry_never_gives(
    _app: Application,
) -> laravel::Result<()> {
    let (reached, seen) = visit(in_tenant("Acme")).await?;

    assert_eq!(reached, Ok(Reach::Gone));
    assert_eq!(seen, None);
    Ok(())
}

#[laravel::test(app = without_the_tenants_table)]
async fn run_runs_work_as_a_tenant_without_the_tenants_table(
    _app: Application,
) -> laravel::Result<()> {
    let (reached, seen) = visit(in_tenant("acme")).await?;

    assert_eq!(reached, Ok(Reach::Yes));
    let greeting = "tenant:acme:greeting".to_owned();
    assert_eq!(seen, Some(("acme".to_owned(), greeting)));
    Ok(())
}

/// With a database for each tenant, the work runs on the tenant's database, which `run` opens.
/// An ID without a tenant has no database, so its work doesn't run.
#[laravel::test(app = with_databases)]
async fn run_runs_work_on_the_database_of_the_tenant(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    redhaven_tenantry::run(tenant_id("acme"), || create!(Note { body: "one" })).await?;
    let notes = Arc::new(Mutex::new(None));
    let work: Work = Box::pin({
        let notes = Arc::clone(&notes);
        async move {
            *notes.lock().unwrap() = Some(Note::query().count().await.unwrap());
            let connection = redhaven_tenant::connection();
            assert_eq!(connection.as_deref(), Some("tenant_acme"));
        }
    });

    let reached = redhaven_tenant::run(in_tenant("acme"), work).await;

    assert_eq!(reached.unwrap(), Reach::Yes);
    assert_eq!(*notes.lock().unwrap(), Some(1));
    let (reached, seen) = visit(in_tenant("globex")).await?;
    assert_eq!(reached, Ok(Reach::Gone));
    assert_eq!(seen, None);
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn connection_is_none_in_one_database(_app: Application) -> laravel::Result<()> {
    let connection = run(tenant_id("acme"), || async {
        Ok(redhaven_tenant::connection())
    });

    assert_eq!(connection.await?, None);
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn connection_is_none_outside_a_tenant(_app: Application) -> laravel::Result<()> {
    assert_eq!(redhaven_tenant::connection(), None);
    let in_central = central(|| async { redhaven_tenant::connection() });
    assert_eq!(in_central.await, None);
    Ok(())
}

async fn listed(after: Option<&str>, limit: u32) -> Result<Vec<String>, String> {
    let page = redhaven_tenant::list(after.map(Id::from), limit).await;
    page.map(|ids| ids.iter().map(ToString::to_string).collect())
        .map_err(|error| error.to_string())
}

#[laravel::test(app = in_one_database)]
async fn list_pages_through_the_ids_of_the_tenants_in_order(
    _app: Application,
) -> laravel::Result<()> {
    for id in ["initech", "acme", "globex"] {
        tenants::create().id(tenant_id(id)).await?;
    }

    assert_eq!(
        listed(None, 2).await,
        Ok(vec!["acme".into(), "globex".into()])
    );
    assert_eq!(listed(Some("globex"), 2).await, Ok(vec!["initech".into()]));
    assert_eq!(listed(Some("b"), 1).await, Ok(vec!["globex".into()]));
    assert_eq!(listed(Some("initech"), 2).await, Ok(vec![]));
    let in_a_tenant = run(tenant_id("acme"), || async { Ok(listed(None, 5).await) });
    assert_eq!(in_a_tenant.await?.map(|ids| ids.len()), Ok(3));
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn list_reads_the_central_database_in_a_tenant(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    let in_a_tenant = run(tenant_id("acme"), || async { Ok(listed(None, 5).await) });

    assert_eq!(in_a_tenant.await?, Ok(vec!["acme".to_owned()]));
    Ok(())
}

#[laravel::test(app = without_the_tenants_table)]
async fn list_gives_an_error_without_the_tenants_table(_app: Application) -> laravel::Result<()> {
    let error = listed(None, 5).await.unwrap_err();

    assert!(error.contains("no `tenants` table"), "{error}");
    Ok(())
}
