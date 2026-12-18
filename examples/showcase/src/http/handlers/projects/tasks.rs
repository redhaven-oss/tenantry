use laravel::inertia;
use laravel::model::{create, update};
use laravel::prelude::*;

use crate::events::TaskCompleted;
use crate::models::{Project, Task, User};
use crate::usage;

#[laravel::input]
#[validate(authenticated)]
pub struct NewTask {
    #[validate(required, max_length(255))]
    title: String,
    #[validate(exists(User::id))]
    assignee_id: Option<i64>,
}

#[laravel::input]
#[validate(authenticated)]
pub struct TaskChange {
    done: bool,
}

pub async fn store(project: Project, Valid(form): Valid<NewTask>) -> laravel::Result<Redirect> {
    create!(Task {
        project: &project,
        title: &form.title,
        assignee_id: form.assignee_id,
    })
    .await?;
    usage::record("task.created").await?;

    inertia::flash("toast", "Task added.")?;

    Ok(Redirect::back())
}

pub async fn update(mut task: Task, Valid(form): Valid<TaskChange>) -> laravel::Result<Redirect> {
    let completes = form.done && !task.done;
    update!(task { done: form.done }).await?;

    if completes {
        TaskCompleted {
            tenant_id: redhaven_tenantry::id()?,
            project_id: task.project_id,
            task_id: task.id,
            title: task.title.clone(),
        }
        .dispatch()
        .await?;
    }

    Ok(Redirect::back())
}
