use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tickets", |table| {
            table.id();
            table.string("tenant_id").index();
            table.string("subject");

            table.foreign(["tenant_id"]).references("tenants", ["id"]);
        })
        .await?;

    tx.schema()
        .create("replies", |table| {
            table.id();
            table.string("tenant_id").index();
            table.foreign_id("ticket_id").constrained();
            table.string("body");
        })
        .await
}
