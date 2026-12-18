use laravel::db::{self, Transaction};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("memos", |table| {
            table.id();
            table.string("tenant_id").index();
            table.string("body");
        })
        .await?;
    let tenant: String = redhaven_tenantry::id()?;
    db::query!(tx, "INSERT INTO memos (tenant_id, body) VALUES ({tenant}, {tenant})")
        .insert()
        .await?;
    Ok(())
}
