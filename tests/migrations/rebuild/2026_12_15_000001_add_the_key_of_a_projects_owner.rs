use laravel::db::Transaction;

// SQLite can't add a foreign key in place, so it copies the rows into a new table.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            table.foreign(["owner_id"]).references("users", ["id"]);
        })
        .await
}
