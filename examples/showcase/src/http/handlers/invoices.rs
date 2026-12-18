use laravel::inertia::{self, Page, props};
use redhaven_tenantry::{Ours, TenantModel};

use crate::models::{Invoice, InvoiceLine};

/// The tenant's invoices, from the central database.
pub async fn index() -> laravel::Result<Page> {
    // `ours` holds the condition of the current tenant. Without it, the guard stops the query.
    let invoices = Invoice::ours().latest(Invoice::created_at).get().await?;

    Ok(inertia::render("Invoices/Index", props! { invoices }))
}

/// `/invoices/acme.01jf3k5f0v8xg1m7c9q2r4t6yw`. The key names its tenant, and `Ours` finds the
/// invoice among the tenant's invoices. Another tenant's key is a 404.
pub async fn show(invoice: Ours<Invoice>) -> laravel::Result<Page> {
    let lines = invoice.lines().order_by(InvoiceLine::created_at).get().await?;
    let invoice = invoice.into_inner();

    Ok(inertia::render("Invoices/Show", props! { invoice, lines }))
}
