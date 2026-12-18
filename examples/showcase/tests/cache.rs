//! `key` keeps each tenant's values apart in a cache store that the tenants share, such as Redis.

use app::models::User;
use app::testing::{id, tenant, url};
use laravel::cache;
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use redhaven_tenantry::run;

fn app_with_a_shared_cache_store() -> Application {
    // The `memory` store stands in for Redis. `SHOWCASE_SHARED_CACHE_STORE=redis` runs these tests
    // on the Redis of `REDIS_URL`.
    let store = std::env::var("SHOWCASE_SHARED_CACHE_STORE").unwrap_or_else(|_| "memory".to_owned());
    app::testing::configure().with_env("CACHE_STORE", store).create()
}

#[laravel::test(app = app_with_a_shared_cache_store)]
async fn each_tenant_counts_its_own_dashboard_views(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    // The same user ID in both tenants, so the same text before `key`.
    let acme_user = run(id("acme"), || User::factory().create()).await?;
    let globex_user = run(id("globex"), || User::factory().create()).await?;

    for _ in 0..3 {
        app.get(url("acme", "/dashboard"))
            .acting_as(&acme_user)
            .await
            .assert_ok();
    }

    app.get(url("globex", "/dashboard"))
        .acting_as(&globex_user)
        .await
        .assert_inertia()
        .equals("views", 1);

    Ok(())
}

#[laravel::test(app = app_with_a_shared_cache_store)]
async fn key_puts_the_tenant_and_its_generation_in_the_key(_app: Application) -> laravel::Result<()> {
    tenant("acme").await?;

    let key = run(id("acme"), async || {
        Ok::<_, laravel::Error>(redhaven_tenantry::key("greeting"))
    })
    .await?;
    assert!(key.starts_with("tenant:acme:"));
    assert!(key.ends_with(":greeting"));

    run(id("acme"), async || {
        cache::put(&redhaven_tenantry::key("greeting"), "hello", 10.minutes()).await
    })
    .await?;
    assert_eq!(cache::get::<String>("greeting").await?, None);
    assert_eq!(cache::get::<String>(&key).await?.as_deref(), Some("hello"));

    Ok(())
}
