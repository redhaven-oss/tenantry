use laravel::inertia;
use laravel::prelude::*;
use redhaven_tenantry::{TenantId, tenants};

/// Takes the tenant down. Each request for it then gets a 503.
pub async fn store(Params(company): Params<String>) -> laravel::Result<Redirect> {
    tenants::down(company.parse::<TenantId>()?).await?;

    inertia::flash("toast", format!("{company} is down for maintenance."))?;

    Ok(Redirect::back())
}

/// Brings the tenant back.
pub async fn destroy(Params(company): Params<String>) -> laravel::Result<Redirect> {
    tenants::up(company.parse::<TenantId>()?).await?;

    inertia::flash("toast", format!("{company} is back up."))?;

    Ok(Redirect::back())
}
