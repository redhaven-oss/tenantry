use laravel::db::Transaction;
use redhaven_tenantry::TenantKey;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("boards", |table| {
            table.string("id").length(TenantKey::MAX_LENGTH).primary();
            table.string("tenant_id").length(63);
            table.string("name");
            table.check("boards_tenant_key", TenantKey::check("id", "tenant_id"));
        })
        .await
}
