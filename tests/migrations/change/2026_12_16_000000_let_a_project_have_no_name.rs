use laravel::db::Transaction;

// PostgreSQL follows the change with `comment on column`, which clears the comment. SQLite copies
// each row into a new table.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            table.string("name").nullable().change();
        })
        .await
}
