//! A database for each tenant: projects, tasks, comments, and members.

use app::events::TaskCompleted;
use app::models::{Comment, Project, Task, User};
use app::testing::{id, tenant, url};
use laravel::broadcast;
use laravel::model::create;
use laravel::testing::prelude::*;
use redhaven_tenantry::run;

#[laravel::test]
async fn each_tenant_sees_only_its_own_database(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    let acme_user = run(id("acme"), || User::factory().create()).await?;
    run(id("acme"), || {
        create!(Project {
            name: "Anvils",
            description: ""
        })
    })
    .await?;
    run(id("globex"), || {
        create!(Project {
            name: "Doomsday device",
            description: ""
        })
    })
    .await?;

    app.get(url("acme", "/projects"))
        .acting_as(&acme_user)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Projects/Index")
        .has_count("projects", 2)
        .equals("projects.0.name", "Anvils")
        .equals("projects.1.name", "Getting started");

    Ok(())
}

#[laravel::test]
async fn the_same_id_is_another_row_on_another_host(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    let acme_user = run(id("acme"), || User::factory().create()).await?;
    let globex_user = run(id("globex"), || User::factory().create()).await?;
    run(id("acme"), || {
        create!(Project {
            id: 100,
            name: "Anvils",
            description: ""
        })
    })
    .await?;
    run(id("globex"), || {
        create!(Project {
            id: 100,
            name: "Doomsday device",
            description: ""
        })
    })
    .await?;

    app.get(url("acme", "/projects/100"))
        .acting_as(&acme_user)
        .await
        .assert_inertia()
        .equals("project.name", "Anvils")
        .equals("channel", "tenants.acme.projects.100");
    app.get(url("globex", "/projects/100"))
        .acting_as(&globex_user)
        .await
        .assert_inertia()
        .equals("project.name", "Doomsday device")
        .equals("channel", "tenants.globex.projects.100");

    Ok(())
}

#[laravel::test]
async fn a_user_creates_a_project_and_joins_it(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let user = run(id("acme"), || User::factory().create()).await?;

    app.post(url("acme", "/projects"))
        .acting_as(&user)
        .form([("name", "Rockets"), ("description", "Faster."), ("public", "true")])
        .await
        .assert_redirect_contains("/projects/");

    let project = run(id("acme"), || {
        Project::query()
            .filter(Project::name.eq("Rockets"))
            .with(Project::members)
            .first_or_fail()
    })
    .await?;
    assert!(project.public);
    assert_eq!(project.members.len(), 1);
    assert_eq!(project.members[0].id, user.id);

    Ok(())
}

#[laravel::test]
async fn tasks_members_and_comments(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let (owner, teammate) = run(id("acme"), async || {
        Ok::<_, laravel::Error>((User::factory().create().await?, User::factory().create().await?))
    })
    .await?;
    let project = run(id("acme"), || {
        create!(Project {
            name: "Anvils",
            description: ""
        })
    })
    .await?;
    let base = format!("/projects/{}", project.id);

    app.post(url("acme", &format!("{base}/members")))
        .acting_as(&owner)
        .form([("user_id", teammate.id.to_string())])
        .await
        .assert_redirect();
    app.post(url("acme", &format!("{base}/tasks")))
        .acting_as(&owner)
        .form([("title", "Forge"), ("assignee_id", &teammate.id.to_string())])
        .await
        .assert_redirect();
    app.post(url("acme", &format!("{base}/comments")))
        .acting_as(&owner)
        .form([("body", "On the project")])
        .await
        .assert_redirect();

    let task = run(id("acme"), || {
        Task::query().filter(Task::title.eq("Forge")).first_or_fail()
    })
    .await?;
    app.post(url("acme", &format!("/tasks/{}/comments", task.id)))
        .acting_as(&teammate)
        .form([("body", "On the task")])
        .await
        .assert_redirect();

    app.get(url("acme", &base))
        .acting_as(&owner)
        .await
        .assert_inertia()
        .component("Projects/Show")
        .has_count("members", 1)
        .equals("members.0.id", teammate.id)
        .equals("tasks.0.assignee.id", teammate.id)
        .equals("tasks.0.comments.0.body", "On the task")
        .equals("comments.0.body", "On the project");

    // A comment belongs to a project or a task, through `#[morph_to]`.
    let comments = run(id("acme"), || Comment::query().count()).await?;
    assert_eq!(comments, 2);

    Ok(())
}

#[laravel::test]
async fn a_completed_task_broadcasts_on_its_tenants_channel(app: Application) -> laravel::Result<()> {
    let broadcasts = broadcast::fake();
    tenant("acme").await?;
    let user = run(id("acme"), || User::factory().create()).await?;
    let task = run(id("acme"), || Task::query().first_or_fail()).await?;

    app.put(url("acme", &format!("/tasks/{}", task.id)))
        .acting_as(&user)
        .form([("done", "true")])
        .await
        .assert_redirect();

    let channel = format!("private-tenants.acme.projects.{}", task.project_id);
    broadcasts.assert_broadcasted_where::<TaskCompleted>(|event| event.channels == [channel.as_str()]);

    Ok(())
}

#[laravel::test]
async fn a_database_assertion_names_the_tenants_connection(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    run(id("acme"), || {
        create!(Project {
            name: "Anvils",
            description: ""
        })
    })
    .await?;

    // The connection of a tenant's database is `tenant_` and its ID.
    app.assert_database_count("projects", 2).connection("tenant_acme").await;
    app.assert_database_count("projects", 1)
        .connection("tenant_globex")
        .await;
    // A tenant table of the central database is counted in `central`, across the tenants.
    redhaven_tenantry::central(|| app.assert_database_count("usage_events", 0)).await;

    Ok(())
}
