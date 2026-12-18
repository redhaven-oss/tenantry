//! A custom resolver, `ByApiToken`, and `by::header("X-Tenant")` on the central host.

use app::http::guards::ApiTokens;
use app::models::{Project, User};
use app::testing::{central_url, id, tenant, url};
use laravel::model::create;
use laravel::testing::prelude::*;
use redhaven_tenantry::run;

/// Gives a user of `tenant` the API token `<tenant>.secret`, and returns it.
async fn token(tenant: &str) -> laravel::Result<String> {
    let token = format!("{tenant}.secret");
    let hash = ApiTokens::hash(&token);
    run(id(tenant), || create!(User::factory() { api_token: Some(hash) })).await?;

    Ok(token)
}

#[laravel::test]
async fn the_token_names_its_tenant(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    run(id("acme"), || {
        create!(Project {
            name: "Acme launch",
            description: ""
        })
    })
    .await?;
    let token = token("acme").await?;

    app.get(central_url("/api/projects"))
        .token(&token)
        .await
        .assert_ok()
        .assert_json_path("0.name", "Acme launch")
        // The `TenantCreated` listener gave the tenant its first project.
        .assert_json_path("1.name", "Getting started")
        .assert_json_count(2);

    Ok(())
}

#[laravel::test]
async fn a_token_of_one_tenant_is_refused_on_another_tenants_host(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    let token = token("acme").await?;

    // The host wins, and the guard finds no user with the token in globex's database.
    app.get(url("globex", "/api/projects"))
        .token(&token)
        .await
        .assert_unauthorized();

    Ok(())
}

#[laravel::test]
async fn a_token_that_names_another_tenant_is_refused(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    let token = token("acme").await?;
    let forged = token.replacen("acme", "globex", 1);

    app.get(central_url("/api/projects"))
        .token(&forged)
        .await
        .assert_unauthorized();
    app.get(central_url("/api/projects"))
        .token("nobody.secret")
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn the_api_creates_a_task(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let project = run(id("acme"), || {
        create!(Project {
            name: "Acme launch",
            description: ""
        })
    })
    .await?;
    let token = token("acme").await?;

    app.post(central_url(&format!("/api/projects/{}/tasks", project.id)))
        .token(&token)
        .json(json!({ "title": "From the API" }))
        .await
        .assert_created()
        .assert_json_path("title", "From the API");

    Ok(())
}

#[laravel::test]
async fn a_server_names_the_tenant_with_a_header(app: Application) -> laravel::Result<()> {
    tenant("globex").await?;
    run(id("globex"), || {
        create!(Project {
            name: "Globex launch",
            description: "",
            public: true
        })
    })
    .await?;

    app.get(central_url("/api/roadmap"))
        .header("x-tenant", "globex")
        .await
        .assert_ok()
        .assert_json_path("tenant", "globex")
        .assert_json_path("projects.0.name", "Globex launch");
    app.get(central_url("/api/roadmap"))
        .header("x-tenant", "nobody")
        .await
        .assert_not_found();

    Ok(())
}

#[laravel::test]
async fn the_dashboard_makes_a_token_with_the_tenants_id(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let user = run(id("acme"), || User::factory().create()).await?;

    app.post(url("acme", "/api-token"))
        .acting_as(&user)
        .from(&url("acme", "/dashboard"))
        .follow_redirects()
        .await
        .assert_ok()
        .assert_see(r#""apiToken":"acme."#);

    Ok(())
}
