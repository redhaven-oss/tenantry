use laravel::db::{self, Transaction};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("projects", |table| {
            table.foreign_id("owner_id").nullable();
            table.index(["tenant_id"]);
        })
        .await?;
    for (tenant_id, name) in [(1, "Alpha"), (2, "Gamma")] {
        db::query!(
            tx,
            "INSERT INTO projects (tenant_id, user_id, name) VALUES ({tenant_id}, 1, {name})"
        )
        .insert()
        .await?;
    }
    Ok(())
}
