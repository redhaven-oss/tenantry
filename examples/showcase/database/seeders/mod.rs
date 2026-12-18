use laravel::model::create;

use crate::models::{Comment, Project, Task, User};

/// Demo data for the current tenant: users, projects, tasks, comments, and members. A tenant
/// seeder needs no `#[seeder]`: `demo:install` and `tenants:seed demo` run it as the tenant.
pub async fn demo() -> laravel::Result<()> {
    let tenant: String = redhaven_tenantry::id()?;

    let owner = create!(User::factory() {
        name: "Olivia Owner",
        email: format!("owner@{tenant}.test"),
    })
    .await?;
    let team = User::factory().count(3).create().await?;

    let website = create!(Project {
        name: "Website relaunch",
        description: "A new site for the spring launch.",
        public: true,
    })
    .await?;
    let billing = create!(Project {
        name: "Billing migration",
        description: "Move the invoices to the new provider.",
    })
    .await?;

    website.members().attach([&owner, &team[0], &team[1]]).await?;
    billing.members().attach([&owner, &team[2]]).await?;

    let titles = ["Write the copy", "Pick the photos", "Test the forms", "Go live"];
    for (index, title) in titles.into_iter().enumerate() {
        let task = create!(Task {
            project: &website,
            title,
            assignee_id: Some(team[index % 2].id),
            done: index == 0,
        })
        .await?;
        if index == 2 {
            create!(Comment {
                user: &owner,
                commentable: &task,
                body: "Test on a phone too."
            })
            .await?;
        }
    }
    for title in ["Export the old invoices", "Map the customers"] {
        create!(Task {
            project: &billing,
            title,
            assignee_id: Some(owner.id)
        })
        .await?;
    }
    create!(Comment {
        user: &team[0],
        commentable: &website,
        body: "The draft is in the shared folder.",
    })
    .await?;

    Ok(())
}

/// The first project of a new tenant. The `TenantCreated` listener runs it.
pub async fn getting_started() -> laravel::Result<()> {
    let project = create!(Project {
        name: "Getting started",
        description: "Invite your team, and add your first tasks.",
    })
    .await?;
    for title in ["Invite your team", "Add a project"] {
        create!(Task {
            project: &project,
            title
        })
        .await?;
    }

    Ok(())
}
