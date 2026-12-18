//! A session stays with the tenant that started it, and the login's rate limit counts each
//! tenant apart with `key`.

use app::models::User;
use app::testing::{central_url, id, tenant, url};
use laravel::model::create;
use laravel::testing::prelude::*;
use redhaven_tenantry::run;

#[laravel::test]
async fn a_user_logs_in_on_the_tenants_host(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let user = run(id("acme"), || User::factory().create()).await?;

    app.post(url("acme", "/login"))
        .form([("email", user.email.as_str()), ("password", "password")])
        .await
        .assert_redirect_to("/dashboard")
        .assert_authenticated_as(&user);

    Ok(())
}

#[laravel::test]
async fn a_user_of_one_tenant_cannot_log_in_on_another(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    let user = run(id("acme"), || User::factory().create()).await?;

    app.post(url("globex", "/login"))
        .from("/login")
        .form([("email", user.email.as_str()), ("password", "password")])
        .await
        .assert_redirect_back_with_errors(&["email"])
        .assert_guest();

    Ok(())
}

#[laravel::test]
async fn the_central_staff_log_in_on_the_central_host(app: Application) -> laravel::Result<()> {
    // Outside a tenant, the default connection is the central database.
    let admin = User::factory().create().await?;

    app.post(central_url("/login"))
        .form([("email", admin.email.as_str()), ("password", "password")])
        .await
        .assert_redirect_to("/admin/companies")
        .assert_authenticated_as(&admin);

    Ok(())
}

#[laravel::test]
async fn a_session_of_one_tenant_is_a_guest_on_another(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    // Both users have the same ID, the worst case for a shared session store.
    let acme_user = run(id("acme"), || User::factory().create()).await?;
    run(id("globex"), || create!(User::factory() { id: acme_user.id })).await?;

    let login = app
        .post(url("acme", "/login"))
        .form([("email", acme_user.email.as_str()), ("password", "password")])
        .await;
    login.assert_authenticated_as(&acme_user);

    app.get(url("acme", "/dashboard"))
        .with_cookies_from(&login)
        .await
        .assert_ok();
    app.get(url("globex", "/dashboard"))
        .with_cookies_from(&login)
        .await
        .assert_redirect_to("/login");

    Ok(())
}

fn app_with_a_shared_cache_store() -> Application {
    // The `memory` store stands in for Redis: one store that every tenant reaches.
    app::testing::configure().with_env("CACHE_STORE", "memory").create()
}

#[laravel::test(app = app_with_a_shared_cache_store)]
async fn failed_logins_on_one_host_do_not_lock_out_another(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    let user = run(id("globex"), || User::factory().create()).await?;

    for _ in 0..5 {
        app.post(url("acme", "/login"))
            .from("/login")
            .form([("email", user.email.as_str()), ("password", "wrong")])
            .await;
    }

    app.post(url("acme", "/login"))
        .from("/login")
        .form([("email", user.email.as_str()), ("password", "wrong")])
        .await
        .assert_too_many_requests();
    app.post(url("globex", "/login"))
        .form([("email", user.email.as_str()), ("password", "password")])
        .await
        .assert_redirect_to("/dashboard");

    Ok(())
}
