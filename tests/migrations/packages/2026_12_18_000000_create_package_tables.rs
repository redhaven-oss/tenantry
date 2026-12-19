use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("package_rows", |table| {
            table.id();
            table.string("tenant_id").length(63).index();
            table.string("body");
        })
        .await?;
    tx.schema()
        .create("package_events", |table| {
            table.id();
            table.string("owner_id").length(63).index();
            table.string("body");
        })
        .await?;
    tx.schema()
        .create("shared_rows", |table| {
            table.id();
            table.string("tenant_id").length(63).index();
            table.string("body");
        })
        .await?;
    tx.schema()
        .create("package_notes", |table| {
            table.id();
            table.string("tenant_id").length(63).index();
            table.foreign_id("package_row_id").constrained();
            table.string("body");
        })
        .await
}
