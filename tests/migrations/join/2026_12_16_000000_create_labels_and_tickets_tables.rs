use laravel::db::Transaction;
use redhaven_tenantry::TenantKey;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    for name in ["labels", "tickets"] {
        tx.schema()
            .create(name, |table| {
                table.string("id").length(TenantKey::MAX_LENGTH).primary();
                table.string("tenant_id").length(63);
                table.string("name");
                table.check(
                    format!("{name}_tenant_key"),
                    TenantKey::check("id", "tenant_id"),
                );
            })
            .await?;
    }
    tx.schema()
        .create("label_ticket", |table| {
            table.string("label_id").length(TenantKey::MAX_LENGTH);
            table.string("ticket_id").length(TenantKey::MAX_LENGTH);

            table.foreign(["label_id"]).references("labels", ["id"]);
            table.foreign(["ticket_id"]).references("tickets", ["id"]);
            table.unique(["label_id", "ticket_id"]);
            table.check(
                "label_ticket_tenant_key",
                TenantKey::same_tenant("label_id", "ticket_id"),
            );
        })
        .await
}
