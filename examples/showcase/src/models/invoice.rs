use laravel::model::{BelongsTo, Draft, HasMany, Hooks, model};
use laravel::time::Timestamp;
use redhaven_tenantry::{TenantKey, TenantModel};

/// An invoice of the company that runs the tracker to a tenant. The invoices of every tenant
/// share one table in the central database, so the model names the central connection: in `run`,
/// the default connection is the tenant's database.
#[redhaven_tenantry::tenant_model]
#[model(connection = "central", hooks)]
pub struct Invoice {
    pub id: TenantKey,
    pub tenant_id: String,
    pub number: String,
    /// The month that the invoice bills, such as `2026-12`.
    pub period: String,
    pub total_cents: i64,
    #[default]
    pub paid: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    // A relationship between tenant models takes the tenant's condition. Without the filter,
    // the model doesn't compile.
    #[has_many(filter = InvoiceLine::scope())]
    pub lines: HasMany<InvoiceLine>,
}

#[redhaven_tenantry::hooks]
impl Hooks for Invoice {
    async fn creating(invoice: &mut Draft<Self>) -> laravel::Result<()> {
        // Tenantry sets `tenant_id` before this hook runs.
        let tenant = invoice.get(Invoice::tenant_id).cloned().unwrap_or_default();
        let period = invoice.get(Invoice::period).cloned().unwrap_or_default();
        invoice.set(Invoice::number, format!("{tenant}-{period}"));

        Ok(())
    }
}

#[redhaven_tenantry::tenant_model]
#[model(connection = "central")]
pub struct InvoiceLine {
    pub id: TenantKey,
    pub tenant_id: String,
    pub invoice_id: TenantKey,
    pub description: String,
    pub quantity: i64,
    pub amount_cents: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,

    #[belongs_to(filter = Invoice::scope())]
    pub invoice: BelongsTo<Invoice>,
}
