use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tickets", |table| {
            table.id();
            table.string("tenant_id").index();
            table.foreign(["tenant_id"]).references("tenants", ["id"]);
            table.string("subject");
        })
        .await
}
