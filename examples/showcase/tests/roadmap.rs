//! `by::path()` on the central host, and `by::origin()` for a tenant's own site.

use app::models::{Project, Task};
use app::testing::{central_url, id, tenant, url};
use laravel::model::create;
use laravel::testing::prelude::*;
use redhaven_tenantry::run;

async fn public_project(tenant: &str, name: &'static str) -> laravel::Result<()> {
    run(id(tenant), async || {
        let project = create!(Project {
            name,
            description: "On the roadmap.",
            public: true
        })
        .await?;
        create!(Task {
            project: &project,
            title: "Done",
            done: true
        })
        .await?;
        create!(Task {
            project: &project,
            title: "Open"
        })
        .await?;
        Ok(())
    })
    .await
}

#[laravel::test]
async fn the_path_names_the_tenant_on_the_central_host(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    public_project("acme", "Acme launch").await?;
    public_project("globex", "Globex launch").await?;

    app.get(central_url("/acme/roadmap"))
        .await
        .assert_ok()
        .assert_inertia()
        .component("Roadmap")
        .equals("tenant.id", "acme")
        .has_count("projects", 1)
        .equals("projects.0.name", "Acme launch")
        .has_count("projects.0.tasks", 2);

    Ok(())
}

#[laravel::test]
async fn a_path_without_a_tenant_is_not_found(app: Application) {
    app.get(central_url("/nobody/roadmap")).await.assert_not_found();
    // No tenant ID has an upper case letter.
    app.get(central_url("/ACME/roadmap")).await.assert_not_found();
}

#[laravel::test]
async fn on_a_tenant_host_the_host_wins(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;

    // The host resolver runs first, so this request is acme's. The handler checks the parameter
    // with `is`.
    app.get(url("acme", "/acme/roadmap")).await.assert_ok();
    app.get(url("acme", "/globex/roadmap")).await.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn a_tenant_site_reads_its_roadmap_by_its_origin(app: Application) -> laravel::Result<()> {
    tenant("initech").await?;
    public_project("initech", "Initech launch").await?;

    app.get(central_url("/api/roadmap"))
        .header("origin", "http://projects.initech.localhost")
        .await
        .assert_ok()
        .assert_json(json!({
            "tenant": "initech",
            "projects": [{ "name": "Initech launch", "tasks": 2, "done": 1 }],
        }));

    Ok(())
}

#[laravel::test]
async fn a_subdomain_site_reads_its_roadmap_by_its_origin(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;

    // `acme.localhost` is one level below the central domain `localhost`, so its label names acme.
    app.get(central_url("/api/roadmap"))
        .header("origin", "http://acme.localhost:8000")
        .await
        .assert_ok()
        .assert_json_path("tenant", "acme");

    Ok(())
}

#[laravel::test]
async fn the_roadmap_feed_needs_a_tenant(app: Application) {
    app.get(central_url("/api/roadmap")).await.assert_not_found();
    app.get(central_url("/api/roadmap"))
        .header("origin", "http://projects.nobody.localhost")
        .await
        .assert_not_found();
}
