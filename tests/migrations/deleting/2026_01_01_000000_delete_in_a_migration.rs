use laravel::db::Transaction;

pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    let tenant: laravel_tenantry::TenantId = laravel_tenantry::id()?;

    laravel_tenantry::tenants::delete(tenant).await
}
