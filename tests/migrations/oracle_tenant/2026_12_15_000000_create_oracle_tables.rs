use laravel::db::Transaction;

/// The oracle's tables in each tenant's database.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("oracle_members", |table| {
            table.id();
            table.string("name");
        })
        .await?;

    tx.schema()
        .create("oracle_documents", |table| {
            table.id();
            table.foreign_id("member_id").references("oracle_members");
            table.string("title");
        })
        .await
}
