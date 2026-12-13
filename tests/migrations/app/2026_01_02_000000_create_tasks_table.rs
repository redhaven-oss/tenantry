use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tasks", |table| {
            table.id();
            table.big_integer("tenant_id");
            table.big_integer("project_id");
            table.string("name");
        })
        .await
}
