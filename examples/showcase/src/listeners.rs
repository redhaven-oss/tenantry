use laravel::event::{Event, listener};
use redhaven_tenantry::{TenantCreated, run};

use crate::seeders;

/// Gives each new tenant its first project. `TenantCreated` comes after the tenant's database is
/// built and its row is written.
#[listener]
pub async fn add_the_first_project(event: Event<TenantCreated>) -> laravel::Result<()> {
    run(&event.tenant.id, seeders::getting_started).await
}
