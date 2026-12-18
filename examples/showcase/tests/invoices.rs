//! Tenant tables in the central database, with tenant keys: `tenant_model`, `ours`, `Ours`, and
//! the checks of `TenantKey::check`.

use app::billing;
use app::models::{Invoice, InvoiceLine, User};
use app::testing::{central_url, id, tenant, url};
use laravel::model::create;
use laravel::testing::prelude::*;
use redhaven_tenantry::{TenantModel, central, run, tenants};

async fn invoice(tenant_id: &str) -> laravel::Result<Invoice> {
    let tenant = tenants::find_or_fail(id(tenant_id)).await?;
    Ok(billing::issue(&tenant).await?.expect("no invoice of this month yet"))
}

#[laravel::test]
async fn an_invoice_gets_its_tenant_and_a_key_of_its_tenant(_app: Application) -> laravel::Result<()> {
    tenant("acme").await?;

    let invoice = invoice("acme").await?;

    assert_eq!(invoice.tenant_id, "acme");
    assert!(invoice.id.as_str().starts_with("acme."));
    // The model's own `creating` hook ran after Tenantry's, which set `tenant_id`.
    assert!(invoice.number.starts_with("acme-"));

    Ok(())
}

#[laravel::test]
async fn a_tenant_lists_only_its_invoices(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    invoice("acme").await?;
    invoice("globex").await?;
    let user = run(id("acme"), || User::factory().create()).await?;

    app.get(url("acme", "/invoices"))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Invoices/Index")
        .has_count("invoices", 1)
        .equals("invoices.0.tenant_id", "acme");

    Ok(())
}

#[laravel::test]
async fn ours_finds_an_invoice_by_its_key(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    let acme_invoice = invoice("acme").await?;
    let globex_invoice = invoice("globex").await?;
    let user = run(id("acme"), || User::factory().create()).await?;

    app.get(url("acme", &format!("/invoices/{}", acme_invoice.id)))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Invoices/Show")
        .equals("invoice.id", acme_invoice.id.as_str())
        .has_count("lines", 2);

    // `Ours` turns a key of another tenant into a 404.
    app.get(url("acme", &format!("/invoices/{}", globex_invoice.id)))
        .acting_as(&user)
        .await
        .assert_not_found();
    // Text that is no key is a 404 too.
    app.get(url("acme", "/invoices/1"))
        .acting_as(&user)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn a_line_cannot_name_another_tenants_invoice(_app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    let globex_invoice = invoice("globex").await?;

    // The guard can't read a bound foreign key, so the table's check refuses the row.
    let result = run(id("acme"), || {
        create!(InvoiceLine {
            invoice: &globex_invoice,
            description: "Stolen",
            quantity: 1,
            amount_cents: 1,
        })
    })
    .await;

    assert!(result.is_err());
    assert_eq!(
        central(|| InvoiceLine::query()
            .filter(InvoiceLine::description.eq("Stolen"))
            .count())
        .await?,
        0
    );

    Ok(())
}

#[laravel::test]
async fn the_central_staff_see_every_invoice_and_mark_one_paid(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    let acme_invoice = invoice("acme").await?;
    invoice("globex").await?;
    let admin = User::factory().create().await?;

    app.get(central_url("/admin/invoices"))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Admin/Invoices/Index")
        .has_count("invoices", 2);

    app.put(central_url(&format!("/admin/invoices/{}", acme_invoice.id)))
        .acting_as(&admin)
        .await
        .assert_redirect();

    let paid = run(id("acme"), || Invoice::ours().find_or_fail(&acme_invoice.id)).await?;
    assert!(paid.paid);

    Ok(())
}

#[laravel::test]
async fn an_invoice_is_issued_once_a_month(_app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let acme = tenants::find_or_fail(id("acme")).await?;

    assert!(billing::issue(&acme).await?.is_some());
    assert!(billing::issue(&acme).await?.is_none());

    Ok(())
}
