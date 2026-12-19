use laravel::db::Transaction;

#[expect(clippy::unused_async, reason = "a tenant migration is an async function")]
pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    let tenant: String = redhaven_tenantry::id()?;
    crate::see(format!("migration {tenant}"));
    Ok(())
}
