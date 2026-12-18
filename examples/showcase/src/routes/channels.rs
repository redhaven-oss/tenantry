use laravel::broadcast::Channels;
use laravel::prelude::*;

use crate::models::{Project, User};

// One broadcast server carries the channels of every tenant, so each name holds the tenant.
pub fn routes(channel: &mut Channels) {
    channel.private("tenants.{tenant}.projects.{project}", member);
    channel.private("tenants.{tenant}.exports.{project}", member);
}

async fn member(Params((tenant, project)): Params<(String, i64)>, user: Authenticated<User>) -> laravel::Result<bool> {
    // Without `is`, a user of one tenant could subscribe to the channel of another tenant's
    // project with the same ID.
    if !redhaven_tenantry::is(&tenant) {
        return Ok(false);
    }

    user.projects().query().filter(Project::id.eq(project)).exists().await
}
