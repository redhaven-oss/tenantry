use laravel::db::Transaction;

pub(crate) async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("tenants", |table| {
            table.string("generation").length(26).nullable();
        })
        .await
}
