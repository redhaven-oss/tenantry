use laravel::db::Transaction;

// A tenant table without a model: what each tenant did, for its invoice.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("usage_events", |table| {
            table.id();
            table.string("tenant_id").length(63);
            table.string("kind");
            table.timestamp("created_at");

            table.index(["tenant_id", "kind"]);
            table.foreign(["tenant_id"]).references("tenants", ["id"]);
        })
        .await
}
