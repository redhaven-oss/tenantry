use laravel::db::Transaction;

/// A tenant's members, and their documents.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("members", |table| {
            table.id();
            table.string("name");
        })
        .await?;

    tx.schema()
        .create("documents", |table| {
            table.id();
            table.foreign_id("member_id").references("members");
            table.string("title");
        })
        .await
}
