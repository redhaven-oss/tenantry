use laravel::inertia::{self, Props, props};
use laravel::prelude::*;
use serde_json::json;

use crate::models::User;

pub struct HandleInertiaRequests;

impl inertia::Middleware for HandleInertiaRequests {
    async fn share(&self, request: &Request) -> laravel::Result<Props> {
        // Each page knows its tenant. On the central host, there is none.
        let tenant = redhaven_tenantry::tenant().await.ok();
        let tenant = tenant.map(|tenant| json!({ "id": tenant.id, "name": tenant.get::<String>("name") }));
        let user: Option<User> = request.user().await?;

        Ok(props! {
            name => laravel::config().app.name.clone(),
            tenant => tenant,
            auth => json!({
                "user": user.map(|user| json!({ "name": user.name, "email": user.email })),
            }),
        })
    }

    fn error_page(&self) -> Option<&str> {
        Some("Error")
    }
}
