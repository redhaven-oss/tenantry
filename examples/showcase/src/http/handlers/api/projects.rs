use laravel::prelude::*;

use crate::models::Project;

/// The tenant's projects. On the central host, the client names the tenant with `X-Tenant`.
pub async fn index() -> laravel::Result<Json<Vec<Project>>> {
    let projects = Project::query()
        .with_count(Project::tasks)
        .order_by(Project::name)
        .get()
        .await?;

    Ok(Json(projects))
}
