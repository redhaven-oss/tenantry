//! The central admin: `tenants::create`, `update`, `add_domain`, `remove_domain`, `down`, `up`,
//! `delete`, `migrate`, and impersonation.

use app::models::{Project, User};
use app::testing::{central_url, id, tenant, url};
use laravel::storage;
use laravel::testing::prelude::*;
use redhaven_tenantry::{central, run, tenants};

async fn admin() -> laravel::Result<User> {
    // Outside a tenant, the default connection is the central database.
    User::factory().create().await
}

fn new_company(domain: &str) -> [(&'static str, String); 6] {
    [
        ("name", "Hooli".to_owned()),
        ("domain", domain.to_owned()),
        ("plan", "pro".to_owned()),
        ("owner_name", "Gavin".to_owned()),
        ("owner_email", "gavin@hooli.test".to_owned()),
        ("owner_password", "a-long-password".to_owned()),
    ]
}

#[laravel::test]
async fn the_admin_needs_a_login_of_the_central_staff(app: Application) -> laravel::Result<()> {
    app.get(central_url("/admin/companies"))
        .await
        .assert_redirect_to("/login");

    Ok(())
}

#[laravel::test]
async fn the_admin_creates_a_company_with_its_owner(app: Application) -> laravel::Result<()> {
    let admin = admin().await?;

    let response = app
        .post(central_url("/admin/companies"))
        .acting_as(&admin)
        .form(new_company("hooli"))
        .await;

    // Without `.id`, `create` gives the tenant a new UUID.
    let hooli = tenants::for_domain("hooli").await?.expect("hooli");
    assert_eq!(hooli.id.as_str().len(), 36);
    response.assert_redirect_to(format!("/admin/companies/{}", hooli.id));
    assert_eq!(hooli.domains, ["hooli"]);
    assert_eq!(hooli.get::<String>("plan").as_deref(), Some("pro"));
    // The owner is in the tenant's database, and the `TenantCreated` listener made a project.
    let (owner, projects) = run(&hooli.id, async || {
        Ok::<_, laravel::Error>((
            User::first_where(User::email.eq("gavin@hooli.test")).await?,
            Project::query().count().await?,
        ))
    })
    .await?;
    assert!(owner.is_some());
    assert_eq!(projects, 1);

    app.post(url("hooli", "/login"))
        .form([("email", "gavin@hooli.test"), ("password", "a-long-password")])
        .await
        .assert_redirect_to("/dashboard");

    Ok(())
}

#[laravel::test]
async fn the_admin_refuses_a_domain_that_serves_no_new_tenant(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let admin = admin().await?;

    // A central domain, another tenant's domain, and text that is no host name.
    for domain in ["localhost", "acme", "hooli.localhost:8000"] {
        app.post(central_url("/admin/companies"))
            .acting_as(&admin)
            .from("/admin/companies/create")
            .form(new_company(domain))
            .await
            .assert_invalid(&["domain"]);
    }
    assert_eq!(tenants::all().await?.len(), 1);

    Ok(())
}

#[laravel::test]
async fn the_admin_shows_a_company_with_its_users(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let user = run(id("acme"), || User::factory().create()).await?;
    let admin = admin().await?;

    app.get(central_url("/admin/companies/acme"))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_inertia()
        .component("Admin/Companies/Show")
        .equals("company.name", "Acme Corporation")
        .equals("company.url", "http://acme.localhost/login")
        .has_count("users", 1)
        .equals("users.0.email", user.email.as_str());

    Ok(())
}

#[laravel::test]
async fn the_admin_changes_the_plan(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let admin = admin().await?;

    app.put(central_url("/admin/companies/acme"))
        .acting_as(&admin)
        .form([("plan", "free")])
        .await
        .assert_redirect();

    let acme = tenants::find_or_fail(id("acme")).await?;
    assert_eq!(acme.get::<String>("plan").as_deref(), Some("free"));

    Ok(())
}

#[laravel::test]
async fn the_admin_adds_and_removes_a_domain(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let admin = admin().await?;

    app.post(central_url("/admin/companies/acme/domains"))
        .acting_as(&admin)
        .form([("domain", "Tracker.Acme.localhost")])
        .await
        .assert_redirect();
    // Tenantry stores a domain in lower case.
    app.get("http://tracker.acme.localhost/login")
        .await
        .assert_ok()
        .assert_inertia()
        .equals("tenant.id", "acme");

    app.delete(central_url("/admin/companies/acme/domains/tracker.acme.localhost"))
        .acting_as(&admin)
        .await
        .assert_redirect();
    app.get("http://tracker.acme.localhost/login").await.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn a_company_down_for_maintenance_answers_503(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let admin = admin().await?;

    app.post(central_url("/admin/companies/acme/maintenance"))
        .acting_as(&admin)
        .await
        .assert_redirect();
    app.get(url("acme", "/login")).await.assert_status(503);
    // `run` still works for a tenant that is down, so the admin page still reads its users.
    app.get(central_url("/admin/companies/acme"))
        .acting_as(&admin)
        .await
        .assert_ok()
        .assert_inertia()
        .equals("company.down", true);

    app.delete(central_url("/admin/companies/acme/maintenance"))
        .acting_as(&admin)
        .await
        .assert_redirect();
    app.get(url("acme", "/login")).await.assert_ok();

    Ok(())
}

#[laravel::test]
async fn the_admin_migrates_a_company(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    let admin = admin().await?;

    app.post(central_url("/admin/companies/acme/migrations"))
        .acting_as(&admin)
        .await
        .assert_redirect();

    Ok(())
}

#[laravel::test]
async fn the_admin_deletes_a_company_with_its_rows_and_files(app: Application) -> laravel::Result<()> {
    // `delete` deletes `tenants/<id>` on each disk. Without a fake, that is the real disk.
    let local = storage::fake("local")?;
    storage::fake("public")?;
    let acme = tenant("acme").await?;
    run(id("acme"), async || {
        app::usage::record("task.created").await?;
        storage::put(&redhaven_tenantry::path("notes.txt"), "hello").await
    })
    .await?;
    app::billing::issue(&acme).await?;
    let admin = admin().await?;

    app.delete(central_url("/admin/companies/acme"))
        .acting_as(&admin)
        .await
        .assert_redirect_to("/admin/companies");

    assert!(tenants::find(id("acme")).await?.is_none());
    local.assert_missing("tenants/acme/notes.txt").await;
    // `delete` deleted the tenant's rows of each tenant table: the lines before their invoices.
    let usage = central(async || laravel::db::connection("central")?.table("usage_events").count().await).await?;
    assert_eq!(usage, 0);
    assert_eq!(central(|| app::models::InvoiceLine::query().count()).await?, 0);
    assert_eq!(central(|| app::models::Invoice::query().count()).await?, 0);
    app.get(url("acme", "/login")).await.assert_not_found();

    Ok(())
}

#[laravel::test]
async fn the_admin_logs_in_as_a_user_of_a_company(app: Application) -> laravel::Result<()> {
    tenant("acme").await?;
    tenant("globex").await?;
    let user = run(id("acme"), || User::factory().create()).await?;
    let admin = admin().await?;

    let start = async || {
        // An Inertia visit gets a 409 with the URL on the tenant's host.
        let response = app
            .post(central_url("/admin/companies/acme/impersonations"))
            .acting_as(&admin)
            .header("x-inertia", "true")
            .form([("user_id", user.id.to_string())])
            .await;
        response.assert_status(409);
        response.header("x-inertia-location").expect("a location").to_owned()
    };

    let link = start().await;
    assert!(link.starts_with("http://acme.localhost/impersonate/"));
    app.get(&link)
        .await
        .assert_redirect_to("/dashboard")
        .assert_authenticated_as(&user);
    // A token works once.
    app.get(&link).await.assert_forbidden();

    // And only on its tenant.
    let link = start().await;
    app.get(link.replace("acme.localhost", "globex.localhost"))
        .await
        .assert_forbidden()
        .assert_guest();

    Ok(())
}
