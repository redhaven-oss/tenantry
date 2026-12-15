use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tasks", |table| {
            table.id();
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.foreign_id("assignee_id").nullable().references("users").null_on_delete();
            table.string("title");
            table.boolean("done").default(false);
            table.timestamps();
        })
        .await
}
