use laravel::db::Transaction;
use redhaven_tenantry::TenantKey;

/// A table with tenant keys and no check that each key starts with its row's tenant.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("labels", |table| {
            table.string("id").length(TenantKey::MAX_LENGTH).primary();
            table.string("tenant_id").length(63);
            table.string("name");
        })
        .await
}
