use laravel::db::Transaction;

/// SQLite changes a column in a new table, and drops the old one. With its foreign keys on, that
/// drop would delete the replies of each entry.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("entries", |table| {
            table.text("body").change();
        })
        .await
}
