use laravel::inertia::{self, HttpResponse};
use laravel::prelude::*;
use redhaven_tenantry::{TenantId, impersonation, tenants};

use crate::http::handlers;

#[laravel::input]
#[validate(authenticated)]
pub struct NewImpersonation {
    #[validate(required)]
    user_id: i64,
}

/// Sends the central admin to the tenant's host, as the user. Tenantry doesn't check who may
/// impersonate: the routes of `/admin` need a login of the central staff.
pub async fn store(
    Params(company): Params<String>,
    Valid(form): Valid<NewImpersonation>,
) -> laravel::Result<HttpResponse> {
    let tenant = tenants::find_or_fail(company.parse::<TenantId>()?).await?;
    let token = impersonation::start(&tenant.id, form.user_id, "/dashboard").await?;

    // `route!` builds from `APP_URL`, the central host. `url` puts the path on the tenant's host.
    let path = route!(handlers::impersonation::show, token)?;
    let Some(url) = tenant.url(&path) else {
        laravel::abort!(409, "The tenant has no domain.");
    };

    // An Inertia visit can't follow a redirect to another host.
    inertia::location(url)
}
