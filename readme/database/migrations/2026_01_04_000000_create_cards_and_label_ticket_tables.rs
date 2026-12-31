use laravel::db::Transaction;
use redhaven_tenantry::TenantKey;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("cards", |table| {
            table.string("id").length(TenantKey::MAX_LENGTH).primary();
            table.string("tenant_id").length(63);
            table.string("board_id").length(TenantKey::MAX_LENGTH);
            table.check(
                "cards_board_tenant_key",
                TenantKey::check("board_id", "tenant_id"),
            );
        })
        .await?;
    tx.schema()
        .create("label_ticket", |table| {
            table.string("label_id").length(TenantKey::MAX_LENGTH);
            table.string("ticket_id").length(TenantKey::MAX_LENGTH);
            table.check(
                "label_ticket_tenant_key",
                TenantKey::same_tenant("label_id", "ticket_id"),
            );
        })
        .await
}
