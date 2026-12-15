use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("projects", |table| {
            table.id();
            table.string("name");
            table.text("description");
            table.boolean("public").default(false);
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("project_user", |table| {
            table.foreign_id("project_id").constrained().cascade_on_delete();
            table.foreign_id("user_id").constrained().cascade_on_delete();

            table.unique(["project_id", "user_id"]);
        })
        .await
}
