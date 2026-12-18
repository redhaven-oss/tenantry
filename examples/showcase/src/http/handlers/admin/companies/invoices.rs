use laravel::inertia;
use laravel::prelude::*;
use redhaven_tenantry::{TenantId, tenants};

use crate::billing;

/// Issues the invoice of this month, from the tenant's plan and usage.
pub async fn store(Params(company): Params<String>) -> laravel::Result<Redirect> {
    let tenant = tenants::find_or_fail(company.parse::<TenantId>()?).await?;

    let message = match billing::issue(&tenant).await? {
        Some(invoice) => format!("Invoice {} issued.", invoice.number),
        None => "This month's invoice exists already.".to_owned(),
    };
    inertia::flash("toast", message)?;

    Ok(Redirect::back())
}
