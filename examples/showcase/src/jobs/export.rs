use laravel::broadcast;
use laravel::queue::{IntoMiddleware, Queueable, job};
use laravel::storage;
use redhaven_tenantry::{TenantId, channel, run};
use serde_json::json;

use crate::models::{Project, Task};

/// Writes a project's tasks to a CSV file in the tenant's directory, and tells the browser.
#[derive(Queueable)]
pub struct ExportTasks {
    pub tenant_id: TenantId,
    pub project_id: i64,
}

#[job]
impl ExportTasks {
    fn middleware(&self) -> impl IntoMiddleware {
        redhaven_tenantry::in_tenant(self.tenant_id.clone())
    }

    pub async fn handle(self) -> laravel::Result<()> {
        // A project that was deleted after the dispatch fails the job.
        let project = Project::find_or_fail(self.project_id).await?;
        let tasks = project.tasks().order_by(Task::id).get().await?;
        let mut csv = String::from("id,title,done\n");
        for task in &tasks {
            csv.push_str(&format!(
                "{},\"{}\",{}\n",
                task.id,
                task.title.replace('"', "\"\""),
                task.done
            ));
        }
        storage::put(&Self::path(self.project_id), csv).await?;

        // `channel` puts the tenant in the name: `tenants.acme.exports.5`.
        broadcast::private(channel(format!("exports.{}", self.project_id)))
            .send("export.ready", json!({ "tasks": tasks.len() }))
            .await
    }

    /// `failed` runs with no tenant, so it runs its work in `run`.
    async fn failed(self, error: &laravel::Error) -> laravel::Result<()> {
        let message = error.to_string();

        run(&self.tenant_id, || {
            broadcast::private(channel(format!("exports.{}", self.project_id)))
                .send("export.failed", json!({ "error": message }))
        })
        .await
    }
}

impl ExportTasks {
    /// The file of a project's export, under the current tenant's directory.
    pub fn path(project_id: i64) -> String {
        redhaven_tenantry::path(format!("exports/project-{project_id}.csv"))
    }
}
