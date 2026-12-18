use laravel::db::Transaction;
use redhaven_tenantry::TenantKey;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("numbered_boards", |table| {
            table.string("id").length(TenantKey::MAX_LENGTH).primary();
            table.big_integer("tenant_id");
            table.string("name");
            table.check(
                "numbered_boards_tenant_key",
                TenantKey::check("id", "tenant_id"),
            );
        })
        .await
}
