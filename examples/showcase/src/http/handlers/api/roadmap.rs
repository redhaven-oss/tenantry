use laravel::prelude::*;
use serde_json::{Value, json};

use crate::models::{Project, Task};

/// The tenant's public projects, for its own site. A browser sends the site's host in `Origin`.
pub async fn index() -> laravel::Result<Json<Value>> {
    let projects = Project::query()
        .filter(Project::public.eq(true))
        .with(Project::tasks)
        .order_by(Project::name)
        .get()
        .await?;

    let projects: Vec<_> = projects
        .iter()
        .map(|project| {
            let done = project.tasks.iter().filter(|task: &&Task| task.done).count();
            json!({ "name": project.name, "tasks": project.tasks.len(), "done": done })
        })
        .collect();

    Ok(Json(
        json!({ "tenant": redhaven_tenantry::id::<String>()?, "projects": projects }),
    ))
}
