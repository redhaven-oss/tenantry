use laravel::inertia::{self, Page, props};
use laravel::prelude::*;

use crate::models::Project;

/// A tenant's public projects, for anyone. On the central host, `by::path()` finds the tenant
/// of `/acme/roadmap`.
pub async fn show(Params(tenant): Params<String>) -> laravel::Result<Page> {
    // On a tenant's own host, the host names the tenant, and the parameter is any text.
    laravel::abort_unless(redhaven_tenantry::is(&tenant), 404)?;

    let projects = Project::query()
        .filter(Project::public.eq(true))
        .with(Project::tasks)
        .order_by(Project::name)
        .get()
        .await?;

    Ok(inertia::render("Roadmap", props! { projects }))
}
