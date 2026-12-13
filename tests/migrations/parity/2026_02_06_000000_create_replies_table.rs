use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("replies", |table| {
            table.id();
            table
                .foreign_id("entry_id")
                .constrained()
                .cascade_on_delete();
        })
        .await?;
    tx.query("INSERT INTO replies (entry_id) SELECT id FROM entries")
        .insert()
        .await?;
    Ok(())
}
