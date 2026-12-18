use laravel::inertia;
use laravel::prelude::*;
use redhaven_tenantry::TenantId;

/// Runs the tenant's pending tenant migrations, as `tenants:migrate acme` does.
pub async fn store(Params(company): Params<String>) -> laravel::Result<Redirect> {
    redhaven_tenantry::migrate(company.parse::<TenantId>()?).await?;

    inertia::flash("toast", format!("{company} is migrated."))?;

    Ok(Redirect::back())
}
