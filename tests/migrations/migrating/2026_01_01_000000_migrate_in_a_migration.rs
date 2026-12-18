use laravel::db::Transaction;

pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    let tenant: redhaven_tenantry::TenantId = redhaven_tenantry::id()?;

    redhaven_tenantry::migrate(tenant).await.map(drop)
}
