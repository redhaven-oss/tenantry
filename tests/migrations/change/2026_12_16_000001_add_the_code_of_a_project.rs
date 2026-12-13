use laravel::db::Transaction;

// PostgreSQL writes the comment with `comment on column`, and MySQL and MariaDB in `alter table`.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            table.string("code").nullable().comment("Each project's code");
        })
        .await
}
