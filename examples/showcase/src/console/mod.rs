use laravel::console::{Console, command};
use laravel::model::create;
use redhaven_tenantry::{TenantId, central, run, tenants};
use serde_json::json;

use crate::billing;
use crate::models::{Invoice, User};
use crate::seeders;

/// The demo tenants: an ID, a name, a domain, and a plan. A domain without a dot is a
/// subdomain of the central domain, such as `acme.localhost`. The demo chooses short IDs, so
/// that its keys, channels, and paths read well. The admin lets Tenantry give a UUID.
const DEMO: [(&str, &str, &str, &str); 3] = [
    ("acme", "Acme Corporation", "acme", "pro"),
    ("globex", "Globex", "globex", "free"),
    ("initech", "Initech", "projects.initech.localhost", "pro"),
];

/// Create the demo tenants with their data, and the central admin.
#[command("demo:install")]
pub async fn install(console: &mut Console) -> laravel::Result<()> {
    // Outside both `run` and `central`, the default connection is the central database.
    if User::query().count().await? == 0 {
        create!(User {
            name: "Central Admin",
            email: "admin@showcase.test",
            password: "password",
        })
        .await?;
    }

    for (id, name, domain, plan) in DEMO {
        let id: TenantId = id.parse()?;
        if tenants::find(&id).await?.is_some() {
            console.info(format!("Tenant `{id}` exists."));
            continue;
        }

        let tenant = tenants::create()
            .id(&id)
            .domain(domain)
            .data(json!({ "name": name, "plan": plan }))
            .await?;
        run(&tenant.id, seeders::demo).await?;

        console.success(format!("Tenant `{id}`: {}", tenant.url("/login").unwrap_or_default()));
    }

    Ok(())
}

/// Issue this month's invoice of each tenant.
#[command("invoices:issue")]
pub async fn issue(console: &mut Console) -> laravel::Result<()> {
    for tenant in tenants::all().await? {
        match billing::issue(&tenant).await? {
            Some(invoice) => console.line(format!("Tenant `{}`: {} issued.", tenant.id, invoice.number)),
            None => console.line(format!("Tenant `{}`: issued already.", tenant.id)),
        }
    }

    // A command runs outside both `run` and `central`, where the guard stops each statement on a
    // tenant table. A report across the tenants runs in `central`.
    let open = central(|| Invoice::query().filter(Invoice::paid.eq(false)).count()).await?;
    console.info(format!("Open invoices of all tenants: {open}."));

    Ok(())
}
