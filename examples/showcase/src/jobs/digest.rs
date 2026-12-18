use laravel::mail;
use laravel::prelude::*;
use laravel::queue::{IntoMiddleware, Queueable, job};
use redhaven_tenantry::TenantId;

use crate::http::handlers::projects;
use crate::mail::ProjectDigest;
use crate::models::{Project, Task};

/// Mails each member of a project its open tasks.
#[derive(Queueable)]
pub struct SendProjectDigest {
    /// A worker runs a job with no tenant, and the framework has no hook around a job.
    pub tenant_id: TenantId,
    /// The ID, not the project: the worker reads a model of a field before the middleware runs,
    /// so it would read it from no tenant's database.
    pub project_id: i64,
}

#[job]
impl SendProjectDigest {
    /// `handle` runs as the tenant.
    fn middleware(&self) -> impl IntoMiddleware {
        redhaven_tenantry::in_tenant(self.tenant_id.clone())
    }

    pub async fn handle(self) -> laravel::Result<()> {
        let project = Project::query()
            .with(Project::members)
            .find_or_fail(self.project_id)
            .await?;
        if project.members.is_empty() {
            return Ok(());
        }
        let open = project
            .tasks()
            .filter(Task::done.eq(false))
            .order_by(Task::id)
            .get()
            .await?;

        // In a job, `route!` builds from `APP_URL`, which no tenant serves. `url` puts the path
        // on the tenant's host.
        let tenant = redhaven_tenantry::tenant().await?;
        let path = route!(projects::show, project.id)?;
        let url = tenant.url(&path).unwrap_or(path);
        let home = tenant.url("").unwrap_or_default();

        mail::to(&project.members)
            .send(ProjectDigest::new(&project, &open, url, home))
            .await?;

        Ok(())
    }
}
