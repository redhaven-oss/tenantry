use laravel::db::Transaction;
use redhaven_tenantry::central;

// SQLite copies each row of `memos` into a new table to change the column. A tenant migration
// runs as its tenant, so the guard stops that copy outside `central`.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    central(async || {
        tx.schema()
            .alter("memos", |table| {
                table.string("body").nullable().change();
            })
            .await
    })
    .await
}
