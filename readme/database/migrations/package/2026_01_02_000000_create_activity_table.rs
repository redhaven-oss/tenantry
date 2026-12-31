use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("activity", |table| {
            table.id();
            table.string("description");
        })
        .await
}
