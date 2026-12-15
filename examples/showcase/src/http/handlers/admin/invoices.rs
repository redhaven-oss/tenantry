use laravel::inertia::{self, Page, props};
use laravel::model::update;
use laravel::prelude::*;

use crate::models::Invoice;

/// The invoices of every tenant. The central host runs in `central`, where a query of a tenant
/// table needs no tenant condition.
pub async fn index() -> laravel::Result<Page> {
    let invoices = Invoice::query().latest(Invoice::created_at).get().await?;

    Ok(inertia::render("Admin/Invoices/Index", props! { invoices }))
}

/// Marks the invoice paid.
pub async fn update(mut invoice: Invoice) -> laravel::Result<Redirect> {
    update!(invoice { paid: true }).await?;

    inertia::flash("toast", format!("Invoice {} is paid.", invoice.number))?;

    Ok(Redirect::back())
}
