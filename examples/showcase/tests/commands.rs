//! Tenantry's commands, and the showcase's own: `demo:install` and `invoices:issue`.

use app::models::{Project, User};
use app::testing::{id, tenant, url};
use laravel::testing::prelude::*;
use redhaven_tenantry::{central, run, tenants};

#[laravel::test]
async fn tenants_list_shows_each_tenant(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("initech").await?;

    app.command("tenants:list")
        .await
        .assert_successful()
        .assert_output_contains("acme")
        .assert_output_contains("projects.initech.localhost");

    Ok(())
}

#[laravel::test]
async fn tenants_migrate_runs_the_tenant_migrations(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;

    app.command("tenants:migrate acme").await.assert_successful();
    app.command("tenants:migrate").await.assert_successful();

    Ok(())
}

#[laravel::test]
async fn tenants_seed_runs_a_tenant_seeder_as_each_tenant(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;

    app.command("tenants:seed demo --tenants=acme")
        .await
        .assert_successful();

    let projects = |tenant: &'static str| run(id(tenant), || Project::query().count());
    // `demo` adds two projects to the project of the `TenantCreated` listener.
    assert_eq!(projects("acme").await?, 3);
    assert_eq!(projects("globex").await?, 1);
    let owner = run(id("acme"), || User::first_where(User::email.eq("owner@acme.test"))).await?;
    assert!(owner.is_some());

    Ok(())
}

#[laravel::test]
async fn a_tenant_seeder_needs_a_name_of_the_provider(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;

    app.command("tenants:seed nothing").await.assert_failed();

    Ok(())
}

#[laravel::test]
async fn tenants_down_and_up(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;

    app.command("tenants:down acme").await.assert_successful();
    app.get(url("acme", "/login")).await.assert_status(503);
    app.get(url("globex", "/login")).await.assert_ok();

    app.command("tenants:up acme").await.assert_successful();
    app.get(url("acme", "/login")).await.assert_ok();

    Ok(())
}

#[laravel::test]
async fn demo_install_makes_the_demo_tenants(app: Application) -> laravel::Result<()> {
    app.command("demo:install").await.assert_successful();

    let ids: Vec<_> = tenants::all()
        .await?
        .into_iter()
        .map(|tenant| tenant.id.to_string())
        .collect();
    assert_eq!(ids, ["acme", "globex", "initech"]);
    assert!(
        User::first_where(User::email.eq("admin@showcase.test"))
            .await?
            .is_some()
    );

    app.post(url("initech", "/login"))
        .form([("email", "owner@initech.test"), ("password", "password")])
        .await
        .assert_redirect_to("/dashboard");

    // A second run keeps what exists.
    app.command("demo:install")
        .await
        .assert_successful()
        .assert_error_output_contains("Tenant `acme` exists.");

    Ok(())
}

#[laravel::test]
async fn invoices_issue_bills_each_tenant_once(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;

    app.command("invoices:issue")
        .await
        .assert_successful()
        .assert_output_contains("Tenant `acme`: acme-")
        .assert_error_output_contains("Open invoices of all tenants: 2.");
    app.command("invoices:issue")
        .await
        .assert_output_contains("Tenant `globex`: issued already.");

    let count = central(|| app::models::Invoice::query().count()).await?;
    assert_eq!(count, 2);

    Ok(())
}
