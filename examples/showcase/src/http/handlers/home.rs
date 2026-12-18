use laravel::inertia::{self, props};
use laravel::prelude::*;
use redhaven_tenantry::tenants;
use serde_json::json;

use crate::http::handlers::{dashboard, roadmap};

/// The central host lists the tenants. A tenant's host goes to its dashboard.
#[laravel::auth::page(home)]
pub async fn show() -> laravel::Result<Response> {
    if redhaven_tenantry::id::<String>().is_ok() {
        return Ok(redirect!(dashboard::show).into_response());
    }

    let mut companies = Vec::new();
    for tenant in tenants::all().await? {
        companies.push(json!({
            "id": tenant.id,
            "name": tenant.get::<String>("name"),
            "domains": tenant.domains,
            "down": tenant.down,
            // The first domain of the tenant, with the scheme and the port of `APP_URL`.
            "url": tenant.url("/login"),
            "roadmap": route!(roadmap::show, tenant.id.as_str())?,
        }));
    }

    Ok(inertia::render("Central/Home", props! { companies }).into_response())
}
