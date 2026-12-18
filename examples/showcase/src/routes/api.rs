use laravel::auth::Authenticate;
use laravel::prelude::*;
use redhaven_tenantry::require_tenant;

use crate::http::guards::ApiTokens;
use crate::http::handlers::api;

pub fn routes(route: &mut Router) {
    route.middleware(require_tenant).group(|route| {
        // Public: `X-Tenant` or `Origin` names the tenant.
        route.get("/roadmap", api::roadmap::index);

        // The client names the tenant, so the token must be a user's of that tenant. The
        // guard reads the users of the tenant's database.
        route.middleware(Authenticate::via::<ApiTokens>()).group(|route| {
            route.get("/projects", api::projects::index);
            route.post("/projects/{project}/tasks", api::tasks::store);
        });
    });
}
