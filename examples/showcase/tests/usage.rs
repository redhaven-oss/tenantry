//! `tenant_table("usage_events")`: a tenant table without a model, which `scope` reads and
//! `redhaven_tenantry::spawn` reads beside the dashboard's queries.

use app::models::{Project, User};
use app::testing::{central_url, id, tenant, url};
use laravel::testing::prelude::*;
use redhaven_tenantry::run;

#[laravel::test]
async fn the_dashboard_shows_the_tenants_own_usage(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    let user = run(id("acme"), || User::factory().create()).await?;
    run(id("acme"), || app::usage::record("task.created")).await?;
    run(id("globex"), || app::usage::record("task.created")).await?;
    run(id("globex"), || app::usage::record("task.created")).await?;

    app.get(url("acme", "/dashboard"))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Dashboard")
        .has_count("usage", 1)
        .equals("usage.0.kind", "task.created")
        .equals("usage.0.count", 1);

    Ok(())
}

#[laravel::test]
async fn a_new_task_is_counted(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let user = run(id("acme"), || User::factory().create()).await?;
    let project = run(id("acme"), || Project::query().first_or_fail()).await?;

    app.post(url("acme", &format!("/projects/{}/tasks", project.id)))
        .acting_as(&user)
        .form([("title", "Count me"), ("assignee_id", "")])
        .await
        .assert_redirect();

    let admin = User::factory().create().await?;
    app.get(central_url("/admin/companies/acme"))
        .acting_as(&admin)
        .await
        .assert_inertia()
        .equals("usage.0.kind", "task.created")
        .equals("usage.0.count", 1);

    Ok(())
}
