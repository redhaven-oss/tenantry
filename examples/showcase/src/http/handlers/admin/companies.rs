//! The tenants, for the staff of the company that runs the tracker. The routes name a tenant
//! `{company}`, because `by::path()` reads a parameter named `tenant`.

pub mod domains;
pub mod impersonations;
pub mod invoices;
pub mod maintenance;
pub mod migrations;

use laravel::hash::Password;
use laravel::inertia::{self, Page, props};
use laravel::model::create;
use laravel::prelude::*;
use laravel::validation::invalid;
use redhaven_tenantry::{Error, Tenant, TenantId, TenantModel, run, tenants};
use serde_json::json;

use crate::billing::Plan;
use crate::models::{Invoice, User};
use crate::usage;

#[laravel::input]
#[validate(authenticated)]
pub struct NewCompany {
    #[validate(required, max_length(255))]
    name: String,
    /// A label such as `hooli`, for `hooli.localhost`, or a domain such as `projects.hooli.localhost`.
    #[transform(lowercase)]
    #[validate(required, max_length(253))]
    domain: String,
    plan: Plan,
    #[validate(required, max_length(255))]
    owner_name: String,
    #[transform(lowercase)]
    #[validate(required, email)]
    owner_email: String,
    #[validate(required, password)]
    owner_password: Password,
}

#[laravel::input]
#[validate(authenticated)]
pub struct CompanyChange {
    plan: Plan,
}

pub async fn index() -> laravel::Result<Page> {
    let companies: Vec<_> = tenants::all().await?.iter().map(summary).collect();

    Ok(inertia::render("Admin/Companies/Index", props! { companies }))
}

pub async fn create() -> Page {
    inertia::render("Admin/Companies/Create", props! {})
}

pub async fn store(Valid(form): Valid<NewCompany>) -> laravel::Result<Redirect> {
    // `create` builds the tenant's database, migrates it, and then writes the tenant's rows.
    // Without `.id`, the tenant gets a new UUID: an ID that the admin chose could be the ID of a
    // deleted tenant. Tenantry refuses a central domain, and one that serves a tenant.
    let created = tenants::create()
        .domain(&form.domain)
        .data(json!({ "name": form.name, "plan": form.plan }))
        .await;
    let tenant = match created {
        Err(error)
            if matches!(
                error.downcast_ref(),
                Some(Error::InvalidDomain { .. } | Error::CentralDomain { .. } | Error::DomainTaken { .. })
            ) =>
        {
            invalid!(domain => error.to_string());
        }
        created => created?,
    };

    // The owner is a user of the tenant, in the tenant's database.
    run(&tenant.id, || {
        create!(User {
            name: &form.owner_name,
            email: &form.owner_email,
            password: &form.owner_password,
        })
    })
    .await?;

    inertia::flash("toast", format!("{} is ready.", form.name))?;

    Ok(redirect!(show, tenant.id.as_str()))
}

pub async fn show(Params(company): Params<String>) -> laravel::Result<Page> {
    let tenant = tenants::find_or_fail(company.parse::<TenantId>()?).await?;
    let (period, month_start) = usage::this_month()?;

    // The central host runs in `central`. `run` runs work as the tenant, even while it is down:
    // its users are in its database, and `ours` reads its invoices.
    let (users, invoices, usage) = run(&tenant.id, async || {
        let users = User::query().order_by(User::name).get().await?;
        let invoices = Invoice::ours().latest(Invoice::created_at).get().await?;
        let usage = usage::since(month_start).await?;
        Ok::<_, laravel::Error>((users, invoices, usage))
    })
    .await?;

    Ok(inertia::render(
        "Admin/Companies/Show",
        props! { company => summary(&tenant), users, invoices, usage, period },
    ))
}

pub async fn update(Params(company): Params<String>, Valid(form): Valid<CompanyChange>) -> laravel::Result<Redirect> {
    // `update` locks the tenant's row while the closure changes its `data`.
    tenants::update(company.parse::<TenantId>()?, |data| data["plan"] = json!(form.plan)).await?;

    inertia::flash("toast", "Plan changed.")?;

    Ok(Redirect::back())
}

pub async fn destroy(Params(company): Params<String>) -> laravel::Result<Redirect> {
    // `delete` takes the tenant down, drops its database, deletes its rows of the tenant tables
    // and its directory `tenants/<id>` on each disk, and removes its row last.
    tenants::delete(company.parse::<TenantId>()?).await?;

    inertia::flash("toast", format!("{company} is deleted."))?;

    Ok(redirect!(index))
}

fn summary(tenant: &Tenant) -> serde_json::Value {
    json!({
        "id": tenant.id,
        "name": tenant.get::<String>("name"),
        "plan": tenant.get::<Plan>("plan"),
        "domains": tenant.domains,
        "down": tenant.down,
        "url": tenant.url("/login"),
    })
}
