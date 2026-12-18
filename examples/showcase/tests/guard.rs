//! The guard stops each statement on a tenant table that could reach another tenant's rows, and
//! names the cause and the fix.

use app::billing;
use app::models::Invoice;
use app::testing::{id, tenant};
use laravel::db::{self, col};
use laravel::model::{create, update};
use laravel::prelude::*;
use redhaven_tenantry::{Error, TenantCondition, TenantModel, central, run, tenants};

fn tenantry(error: &laravel::Error) -> &Error {
    error.downcast_ref::<Error>().expect("a Tenantry error")
}

async fn invoice_of(tenant_id: &str) -> laravel::Result<Invoice> {
    tenant(tenant_id).await?;
    let tenant = tenants::find_or_fail(id(tenant_id)).await?;
    Ok(billing::issue(&tenant).await?.expect("a new invoice"))
}

#[laravel::test]
async fn a_query_without_the_tenant_condition_is_stopped(_app: Application) -> laravel::Result<()> {
    invoice_of("acme").await?;

    let error = run(id("acme"), || Invoice::query().get()).await.unwrap_err();

    assert!(matches!(
        tenantry(&error),
        Error::Unscoped {
            condition: TenantCondition::Missing,
            ..
        }
    ));
    assert!(error.to_string().contains("invoices"));
    // `ours` adds the condition.
    assert_eq!(run(id("acme"), || Invoice::ours().get()).await?.len(), 1);

    Ok(())
}

#[laravel::test]
async fn a_query_of_a_tenant_table_without_a_model_needs_scope(_app: Application) -> laravel::Result<()> {
    tenant("acme").await?;

    let error = run(id("acme"), async || {
        db::connection("central")?.table("usage_events").count().await
    })
    .await
    .unwrap_err();
    assert!(matches!(tenantry(&error), Error::Unscoped { .. }));

    let count = run(id("acme"), async || {
        db::connection("central")?
            .table("usage_events")
            .filter(redhaven_tenantry::scope(col("tenant_id")))
            .count()
            .await
    })
    .await?;
    assert_eq!(count, 0);

    Ok(())
}

#[laravel::test]
async fn the_tenant_condition_under_or_is_stopped(_app: Application) -> laravel::Result<()> {
    invoice_of("acme").await?;

    // `Invoice::scope()` has no `|`, so this needs the condition of `redhaven_tenantry::scope`.
    let error = run(id("acme"), || {
        Invoice::query()
            .filter(redhaven_tenantry::scope(Invoice::tenant_id) | Invoice::paid.eq(true))
            .get()
    })
    .await
    .unwrap_err();

    assert!(matches!(
        tenantry(&error),
        Error::Unscoped {
            condition: TenantCondition::Loose,
            ..
        }
    ));

    Ok(())
}

#[laravel::test]
async fn a_key_of_another_tenant_is_stopped(_app: Application) -> laravel::Result<()> {
    let globex_invoice = invoice_of("globex").await?;
    tenant("acme").await?;

    let error = run(id("acme"), || Invoice::find(globex_invoice.id.clone()))
        .await
        .unwrap_err();

    assert!(matches!(tenantry(&error), Error::OtherTenant { .. }));

    Ok(())
}

#[laravel::test]
async fn a_query_built_before_run_is_stopped(_app: Application) -> laravel::Result<()> {
    invoice_of("acme").await?;

    // `ours` reads the tenant when it is called: here, no tenant, so it writes `0 = 1`.
    let query = Invoice::ours();
    let error = run(id("acme"), || query.get()).await.unwrap_err();

    assert!(matches!(
        tenantry(&error),
        Error::Unscoped {
            condition: TenantCondition::NoRow,
            ..
        }
    ));

    Ok(())
}

#[laravel::test]
async fn an_update_cannot_move_a_row_to_another_tenant(_app: Application) -> laravel::Result<()> {
    let invoice = invoice_of("acme").await?;
    tenant("globex").await?;

    let error = run(id("acme"), || {
        Invoice::ours()
            .filter(Invoice::id.eq(invoice.id.clone()))
            .update_values(laravel::db::values! { tenant_id: "globex" })
    })
    .await
    .unwrap_err();

    assert!(matches!(tenantry(&error), Error::MovesRows { .. }));

    Ok(())
}

#[laravel::test]
async fn a_create_needs_a_tenant(_app: Application) -> laravel::Result<()> {
    tenant("acme").await?;

    let error = central(|| {
        create!(Invoice {
            period: "2026-12",
            total_cents: 0
        })
    })
    .await
    .unwrap_err();

    assert!(matches!(tenantry(&error), Error::NoTenant));

    Ok(())
}

#[laravel::test]
async fn work_outside_both_run_and_central_is_stopped(_app: Application) -> laravel::Result<()> {
    invoice_of("acme").await?;

    // A test, a command, and a seeder run outside both. A report across the tenants runs in
    // `central`.
    let error = Invoice::query().count().await.unwrap_err();
    assert!(matches!(tenantry(&error), Error::Outside { .. }));
    assert_eq!(central(|| Invoice::query().count()).await?, 1);

    Ok(())
}

#[laravel::test]
async fn a_save_of_its_own_row_passes(_app: Application) -> laravel::Result<()> {
    let mut invoice = invoice_of("acme").await?;

    // A save updates the row by its key, which names the tenant.
    run(id("acme"), || update!(invoice { paid: true })).await?;

    Ok(())
}
