use laravel::db::{Driver, Transaction};

pub(crate) async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    let without = "SELECT id FROM tenants WHERE generation IS NULL";
    let without = tx.query(without).select_as::<String>().await?;
    let give = match tx.driver() {
        Driver::Postgres => "UPDATE tenants SET generation = $1 WHERE id = $2",
        _ => "UPDATE tenants SET generation = ? WHERE id = ?",
    };
    for id in without {
        let generation = laravel::str::ulid().to_string().to_ascii_lowercase();
        let given = tx.query(give).bind(generation).bind(id);
        given.statement().await?;
    }
    tx.schema()
        .create("tenant_gates", |table| {
            table.string("id").primary();
            table.string("generation").length(26);

            table.foreign(["id"]).references("tenants", ["id"]);
        })
        .await?;

    tx.query("INSERT INTO tenant_gates (id, generation) SELECT id, generation FROM tenants")
        .statement()
        .await
        .map(drop)
}
