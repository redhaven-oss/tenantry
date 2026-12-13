use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("own_rows", |table| {
            table.id();
            table.string("tenant_id").index();
            table.string("body");
        })
        .await
}
