use laravel::inertia;
use laravel::prelude::*;

use crate::jobs::SendProjectDigest;
use crate::models::Project;

pub async fn store(project: Project) -> laravel::Result<Redirect> {
    // A job doesn't get the tenant of the code that dispatches it, so it carries the tenant's ID.
    SendProjectDigest {
        tenant_id: redhaven_tenantry::id()?,
        project_id: project.id,
    }
    .dispatch()
    .await?;

    inertia::flash("toast", "The digest is on its way to the members.")?;

    Ok(Redirect::back())
}
