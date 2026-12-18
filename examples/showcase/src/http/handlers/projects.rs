pub mod attachments;
pub mod comments;
pub mod digest;
pub mod export;
pub mod members;
pub mod tasks;

use laravel::auth::Authenticated;
use laravel::inertia::{self, Page, props};
use laravel::model::{create, update};
use laravel::prelude::*;

use crate::models::{Attachment, Comment, Project, Task, User};

#[laravel::input(fills = Project)]
#[validate(authenticated)]
pub struct NewProject {
    #[validate(required, max_length(255))]
    pub name: String,
    #[validate(max_length(5000))]
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub public: bool,
}

#[laravel::input]
#[validate(authenticated)]
pub struct ProjectChange {
    public: bool,
}

pub async fn index() -> laravel::Result<Page> {
    let projects = Project::query()
        .with_count((Project::tasks, Project::members))
        .order_by(Project::name)
        .get()
        .await?;

    Ok(inertia::render("Projects/Index", props! { projects }))
}

pub async fn create() -> Page {
    inertia::render("Projects/Create", props! {})
}

pub async fn store(
    Authenticated(user): Authenticated<User>,
    Valid(input): Valid<NewProject>,
) -> laravel::Result<Redirect> {
    let project = create!(Project { ..input }).await?;
    project.members().attach(&user).await?;

    inertia::flash("toast", "Project created.")?;

    Ok(redirect!(show, &project))
}

pub async fn show(project: Project) -> laravel::Result<Page> {
    let tasks = project
        .tasks()
        .with((Task::assignee, Task::comments.with(Comment::user)))
        .order_by(Task::id)
        .get()
        .await?;
    let members = project.members().query().order_by(User::name).get().await?;
    let comments = project
        .comments()
        .with(Comment::user)
        .oldest(Comment::created_at)
        .get()
        .await?;
    let attachments = project.attachments().latest(Attachment::created_at).get().await?;
    let users = User::query().order_by(User::name).get().await?;
    // The name that the browser subscribes to. It holds the tenant, as the channel of
    // `TaskCompleted` does: `tenants.acme.projects.5`.
    let channel = redhaven_tenantry::channel(format!("projects.{}", project.id));

    Ok(inertia::render(
        "Projects/Show",
        props! { project, tasks, members, comments, attachments, users, channel },
    ))
}

pub async fn update(mut project: Project, Valid(form): Valid<ProjectChange>) -> laravel::Result<Redirect> {
    update!(project { public: form.public }).await?;

    inertia::flash("toast", "Project updated.")?;

    Ok(Redirect::back())
}
