//! Queued jobs carry their tenant's ID, and `in_tenant` runs `handle` as the tenant.

use app::jobs::{ExportTasks, SendProjectDigest};
use app::mail::ProjectDigest;
use app::models::{Project, Task, User};
use app::testing::{id, tenant, url};
use laravel::model::create;
use laravel::testing::prelude::*;
use laravel::{broadcast, mail, storage};
use redhaven_tenantry::run;

async fn project_with_a_member() -> laravel::Result<(User, Project)> {
    tenant("acme").await?;
    run(id("acme"), async || {
        let user = User::factory().create().await?;
        let project = create!(Project {
            name: "Anvils",
            description: ""
        })
        .await?;
        project.members().attach(&user).await?;
        create!(Task {
            project: &project,
            title: "Forge"
        })
        .await?;
        create!(Task {
            project: &project,
            title: "Ship",
            done: true
        })
        .await?;
        Ok((user, project))
    })
    .await
}

#[laravel::test]
async fn the_digest_runs_as_its_tenant_on_a_worker(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let (user, project) = project_with_a_member().await?;

    // `app.job` runs the job as a worker does: outside any tenant, through its middleware.
    app.job(SendProjectDigest {
        tenant_id: id("acme"),
        project_id: project.id,
    })
    .await
    .assert_succeeded();

    mail.assert_sent_where::<ProjectDigest>(|sent| {
        let digest = sent.mailable();
        sent.has_to(&user.email)
            && digest.tasks == ["Forge"]
            // `route!` in a job builds from `APP_URL`. `Tenant::url` puts the link on the
            // tenant's host, and the header links to it too.
            && digest.url == format!("http://acme.localhost/projects/{}", project.id)
            && sent.html().is_some_and(|html| html.contains("href=\"http://acme.localhost\""))
    });

    Ok(())
}

#[laravel::test]
async fn the_project_page_queues_the_digest(app: Application) -> laravel::Result<()> {
    let mail = mail::fake();
    let (user, project) = project_with_a_member().await?;

    app.post(url("acme", &format!("/projects/{}/digest", project.id)))
        .acting_as(&user)
        .await
        .assert_redirect();

    mail.assert_sent::<ProjectDigest>();

    Ok(())
}

#[laravel::test]
async fn the_export_writes_to_the_tenants_directory(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let broadcasts = broadcast::fake();
    let (user, project) = project_with_a_member().await?;

    app.job(ExportTasks {
        tenant_id: id("acme"),
        project_id: project.id,
    })
    .await
    .assert_succeeded();

    let path = format!("tenants/acme/exports/project-{}.csv", project.id);
    disk.assert_exists(&path).await;
    let ready = broadcasts.broadcast_named("export.ready");
    assert_eq!(
        ready[0].channels,
        [format!("private-tenants.acme.exports.{}", project.id)]
    );

    app.get(url("acme", &format!("/projects/{}/export", project.id)))
        .acting_as(&user)
        .await
        .assert_ok()
        .assert_download("Anvils.csv")
        .assert_see("Forge");

    Ok(())
}

#[laravel::test]
async fn a_failed_export_tells_the_tenants_channel(_app: Application) -> laravel::Result<()> {
    let broadcasts = broadcast::fake();
    tenant("acme").await?;

    // No project 999. `failed` runs with no tenant, so it calls `run`.
    let result = ExportTasks {
        tenant_id: id("acme"),
        project_id: 999,
    }
    .dispatch()
    .await;

    assert!(result.is_err());
    let failed = broadcasts.broadcast_named("export.failed");
    assert_eq!(failed[0].channels, ["private-tenants.acme.exports.999"]);

    Ok(())
}
