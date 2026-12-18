//! `by::domain_or_subdomain()`, `by::path()`, `require_tenant`, and `require_central`.

use app::models::User;
use app::testing::{central_url, id, tenant, url};
use laravel::testing::prelude::*;
use redhaven_tenantry::run;

#[laravel::test]
async fn a_subdomain_serves_its_tenant(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;

    app.get(url("acme", "/login"))
        .await
        .assert_ok()
        .assert_inertia()
        .component("Auth/Login")
        .equals("tenant.id", "acme")
        .equals("tenant.name", "Acme Corporation");

    Ok(())
}

#[laravel::test]
async fn a_domain_of_its_own_serves_its_tenant(app: Application) -> laravel::Result<()> {
    tenant("initech").await?;

    app.get(url("initech", "/login"))
        .await
        .assert_ok()
        .assert_inertia()
        .equals("tenant.id", "initech");

    Ok(())
}

#[laravel::test]
async fn hosts_match_without_regard_to_case(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;

    app.get("http://ACME.Localhost/login")
        .await
        .assert_ok()
        .assert_inertia()
        .equals("tenant.id", "acme");

    Ok(())
}

#[laravel::test]
async fn a_host_without_a_tenant_is_not_found(app: Application) {
    app.get(url("nobody", "/login")).await.assert_not_found();
    app.get("http://projects.nobody.localhost/login")
        .await
        .assert_not_found();
}

#[laravel::test]
async fn the_central_host_lists_the_tenants(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("initech").await?;

    app.get(central_url("/"))
        .await
        .assert_ok()
        .assert_inertia()
        .component("Central/Home")
        .equals("tenant", json!(null))
        .has_count("companies", 2)
        // `Tenant::url` puts a subdomain below the host of `APP_URL`.
        .equals("companies.0.url", "http://acme.localhost/login")
        .equals("companies.0.roadmap", "http://localhost/acme/roadmap")
        .equals("companies.1.url", "http://projects.initech.localhost/login");

    Ok(())
}

#[laravel::test]
async fn tenant_pages_are_not_found_on_the_central_host(app: Application) {
    app.get(central_url("/dashboard")).await.assert_not_found();
    app.get(central_url("/projects")).await.assert_not_found();
}

#[laravel::test]
async fn central_pages_are_not_found_on_a_tenant_host(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let user = run(id("acme"), || User::factory().create()).await?;

    app.get(url("acme", "/admin/companies"))
        .acting_as(&user)
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn a_tenant_home_page_leads_to_the_dashboard(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let user = run(id("acme"), || User::factory().create()).await?;

    app.get(url("acme", "/"))
        .acting_as(&user)
        .await
        .assert_redirect_to("/dashboard");

    Ok(())
}
