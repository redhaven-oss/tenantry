use laravel::inertia;
use laravel::prelude::*;
use laravel::storage::{self, FileResponse};

use crate::jobs::ExportTasks;
use crate::models::Project;

pub async fn store(project: Project) -> laravel::Result<Redirect> {
    ExportTasks {
        tenant_id: redhaven_tenantry::id()?,
        project_id: project.id,
    }
    .dispatch()
    .await?;

    inertia::flash("toast", "The export runs in the queue.")?;

    Ok(Redirect::back())
}

pub async fn show(project: Project) -> laravel::Result<FileResponse> {
    let path = ExportTasks::path(project.id);

    Ok(storage::download(&path)?.name(format!("{}.csv", project.name)))
}
