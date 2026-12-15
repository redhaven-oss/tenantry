use laravel::event::Event;

/// A task is done. The event names its channel from its fields, so it carries the tenant's ID:
/// one broadcast server carries the channels of every tenant.
#[derive(Event)]
#[event(broadcast(private = "tenants.{tenant_id}.projects.{project_id}"))]
pub struct TaskCompleted {
    pub tenant_id: String,
    pub project_id: i64,
    pub task_id: i64,
    pub title: String,
}
