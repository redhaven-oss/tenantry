//! The authorization of a broadcast channel checks the tenant in the channel's name with `is`.

use app::models::{Project, User};
use app::testing::{id, tenant, url};
use laravel::model::create;
use laravel::testing::prelude::*;
use redhaven_tenantry::run;

fn app_with_reverb() -> Application {
    // `log` and `discard` authorize no channel, so the test names a Reverb connection. The
    // authorization signs the channel and needs no server.
    app::testing::configure()
        .with_envs([
            ("BROADCAST_CONNECTION", "reverb"),
            ("REVERB_APP_ID", "showcase"),
            ("REVERB_APP_KEY", "showcase-key"),
            ("REVERB_APP_SECRET", "showcase-secret"),
        ])
        .create()
}

async fn member(tenant_id: &str) -> laravel::Result<(User, Project)> {
    tenant(tenant_id).await?;
    run(id(tenant_id), async || {
        let user = User::factory().create().await?;
        let project = create!(Project {
            name: "Anvils",
            description: ""
        })
        .await?;
        project.members().attach(&user).await?;
        Ok((user, project))
    })
    .await
}

#[laravel::test(app = app_with_reverb)]
async fn a_member_subscribes_to_the_projects_channel(app: Application) -> laravel::Result<()> {
    let (user, project) = member("acme").await?;

    app.post(url("acme", "/broadcasting/auth"))
        .acting_as(&user)
        .form([
            ("socket_id", "1234.5678".to_owned()),
            ("channel_name", format!("private-tenants.acme.projects.{}", project.id)),
        ])
        .await
        .assert_ok()
        .assert_json_path_where("auth", |auth: String| auth.starts_with("showcase-key:"));

    Ok(())
}

#[laravel::test(app = app_with_reverb)]
async fn a_user_cannot_subscribe_to_another_tenants_channel(app: Application) -> laravel::Result<()> {
    // Both users are members of a project 100 in their own tenant.
    let (acme_user, _) = member("acme").await?;
    let (_, globex_project) = member("globex").await?;

    app.post(url("acme", "/broadcasting/auth"))
        .acting_as(&acme_user)
        .form([
            ("socket_id", "1234.5678".to_owned()),
            (
                "channel_name",
                format!("private-tenants.globex.projects.{}", globex_project.id),
            ),
        ])
        .await
        .assert_forbidden();

    Ok(())
}
