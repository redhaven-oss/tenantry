use laravel::db::Transaction;
use redhaven_tenantry::TenantKey;

// Tenant tables in the central database: the invoices that the company that runs the tracker
// sends to each tenant. Each row has a tenant key, such as `acme.01jf3k5f0v8xg1m7c9q2r4t6yw`.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("invoices", |table| {
            table.string("id").length(TenantKey::MAX_LENGTH).primary();
            // A text tenant column, so that it can refer to `tenants.id`. The key refuses a row
            // that work as a deleted tenant writes after the delete.
            table.string("tenant_id").length(63).index();
            table.string("number").unique();
            table.string("period");
            table.big_integer("total_cents");
            table.boolean("paid").default(false);
            table.timestamps();

            table.foreign(["tenant_id"]).references("tenants", ["id"]);
            table.check("invoices_tenant_key", TenantKey::check("id", "tenant_id"));
        })
        .await?;

    tx.schema()
        .create("invoice_lines", |table| {
            table.string("id").length(TenantKey::MAX_LENGTH).primary();
            table.string("tenant_id").length(63).index();
            table.string("invoice_id").length(TenantKey::MAX_LENGTH);
            table.string("description");
            table.big_integer("quantity");
            table.big_integer("amount_cents");
            table.timestamps();

            table.foreign(["tenant_id"]).references("tenants", ["id"]);
            table
                .foreign(["invoice_id"])
                .references("invoices", ["id"])
                .cascade_on_delete();
            table.check("invoice_lines_tenant_key", TenantKey::check("id", "tenant_id"));
            // The guard can't read the bound `invoice_id` of an insert, so this check keeps each
            // line on an invoice of its own tenant.
            table.check(
                "invoice_lines_invoice_tenant_key",
                TenantKey::check("invoice_id", "tenant_id"),
            );
        })
        .await
}
