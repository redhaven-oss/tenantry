use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("name");
            table.string("email");
            table.string("password");
            table.string("remember_token").nullable();
        })
        .await?;
    tx.schema()
        .create("projects", |table| {
            table.id();
            table.string("tenant_id").index();
            table.string("name");
            table.string("locale").default("en");
        })
        .await?;
    tx.schema()
        .create("orders", |table| {
            table.id();
            table.big_integer("user_id");
        })
        .await
}
