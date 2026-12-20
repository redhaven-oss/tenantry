use laravel::db::Transaction;

pub(crate) async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("tenant_gates", |table| {
            table.string("id").primary();
            table.string("generation").length(26).nullable();

            table.foreign(["id"]).references("tenants", ["id"]);
        })
        .await?;

    tx.query("INSERT INTO tenant_gates (id, generation) SELECT id, generation FROM tenants")
        .statement()
        .await
        .map(drop)
}
