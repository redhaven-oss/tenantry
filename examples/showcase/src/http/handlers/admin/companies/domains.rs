use laravel::inertia;
use laravel::prelude::*;
use laravel::validation::invalid;
use redhaven_tenantry::{TenantId, tenants};

#[laravel::input]
#[validate(authenticated)]
pub struct NewDomain {
    #[transform(lowercase)]
    #[validate(required, max_length(253))]
    domain: String,
}

/// Gives the tenant one more host. Its first domain stays the one that `Tenant::url` uses.
pub async fn store(Params(company): Params<String>, Valid(form): Valid<NewDomain>) -> laravel::Result<Redirect> {
    let id: TenantId = company.parse()?;
    if let Some(owner) = tenants::for_domain(&form.domain).await? {
        invalid!(domain => format!("The domain serves the tenant `{}`.", owner.id));
    }

    // Tenantry refuses a central domain and any text that is no host name.
    if let Err(error) = tenants::add_domain(&id, &form.domain).await {
        invalid!(domain => error.to_string());
    }

    inertia::flash("toast", format!("{} serves {company}.", form.domain))?;

    Ok(Redirect::back())
}

pub async fn destroy(Params((company, domain)): Params<(String, String)>) -> laravel::Result<Redirect> {
    tenants::remove_domain(company.parse::<TenantId>()?, &domain).await?;

    inertia::flash("toast", format!("{domain} no longer serves {company}."))?;

    Ok(Redirect::back())
}
