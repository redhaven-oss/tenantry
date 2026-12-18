//! `path` keeps a tenant's files under `tenants/<id>`, and `throttle` counts each tenant apart.

use app::models::{Attachment, Project, User};
use app::testing::{id, tenant, url};
use laravel::http::client::Attachment as Upload;
use laravel::model::create;
use laravel::storage;
use laravel::testing::prelude::*;
use redhaven_tenantry::run;

async fn user_and_project(tenant_id: &str) -> laravel::Result<(User, Project)> {
    tenant(tenant_id).await?;
    run(id(tenant_id), async || {
        Ok((
            User::factory().create().await?,
            create!(Project {
                name: "Anvils",
                description: ""
            })
            .await?,
        ))
    })
    .await
}

#[laravel::test]
async fn an_upload_is_stored_under_the_tenants_directory(app: Application) -> laravel::Result<()> {
    let disk = storage::fake("local")?;
    let (user, project) = user_and_project("acme").await?;

    app.post(url("acme", &format!("/projects/{}/attachments", project.id)))
        .acting_as(&user)
        .attach("file", Upload::from_data(b"The plan.".to_vec(), "plan.txt"))
        .await
        .assert_redirect();

    let attachment = run(id("acme"), || Attachment::query().first_or_fail()).await?;
    assert!(attachment.path.starts_with("tenants/acme/attachments/"));
    disk.assert_exists(&attachment.path).await;

    app.get(url(
        "acme",
        &format!("/projects/{}/attachments/{}", project.id, attachment.id),
    ))
    .acting_as(&user)
    .await
    .assert_ok()
    .assert_download("plan.txt");

    Ok(())
}

fn app_with_a_shared_cache_store() -> Application {
    app::testing::configure().with_env("CACHE_STORE", "memory").create()
}

#[laravel::test(app = app_with_a_shared_cache_store)]
async fn uploads_are_throttled_for_each_tenant_apart(app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    // Both users have the same ID, which the framework's `Throttle` counts as one client.
    let (acme_user, acme_project) = user_and_project("acme").await?;
    tenant("globex").await?;
    let (globex_user, globex_project) = run(id("globex"), async || {
        Ok::<_, laravel::Error>((
            create!(User::factory() { id: acme_user.id }).await?,
            create!(Project {
                name: "Anvils",
                description: ""
            })
            .await?,
        ))
    })
    .await?;

    let upload = async |user: &User, tenant: &str, project: &Project| {
        app.post(url(tenant, &format!("/projects/{}/attachments", project.id)))
            .acting_as(user)
            .attach("file", Upload::fake("notes.txt", 1))
            .await
    };
    for _ in 0..20 {
        upload(&acme_user, "acme", &acme_project).await.assert_redirect();
    }

    upload(&acme_user, "acme", &acme_project)
        .await
        .assert_too_many_requests();
    upload(&globex_user, "globex", &globex_project).await.assert_redirect();

    Ok(())
}
