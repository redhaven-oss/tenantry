//! The scope of `redhaven-tenant-contract` holds what Tenantry's own scope holds, on each path that enters
//! or carries a scope: the tenant's ID as text, central, or outside both.

mod common;

use std::sync::{Arc, Mutex};

use common::tenant_id;
use laravel::db::{self, Condition, col};
use laravel::event::Event;
use laravel::foundation::ApplicationBuilder;
use laravel::prelude::*;
use laravel::queue::{IntoMiddleware, Queueable, job};
use laravel::testing::prelude::*;
use redhaven_tenant_contract::{Current, Id};
use redhaven_tenantry::impersonation;
use redhaven_tenantry::{
    TenantEntered, TenantId, TenantLeft, TenantryServiceProvider, by, central, in_tenant, run,
    scope, tenants,
};

/// What Tenantry's own scope says, read through its public API. `id` names the tenant. Else
/// `scope` matches every row in central, and no row outside both.
fn tenantry() -> Current {
    if let Ok(id) = redhaven_tenantry::id::<String>() {
        return Current::Tenant(Id::from(id.as_str()));
    }
    let condition = format!("{:?}", scope(col("tenant_id")));
    if condition == format!("{:?}", db::all(None::<Condition>)) {
        return Current::Central;
    }
    assert_eq!(
        condition,
        format!("{:?}", db::any(None::<Condition>)),
        "`scope` outside a tenant matches every row or none"
    );
    Current::Outside
}

/// The scope of the work, after a check that both scopes hold it.
fn both() -> Current {
    let shared = redhaven_tenant_contract::current();
    assert_eq!(
        shared,
        tenantry(),
        "the scope of `redhaven-tenant-contract` differs from Tenantry's"
    );
    shared
}

fn tenant(id: &str) -> Current {
    Current::Tenant(Id::from(id))
}

/// What each `see` saw: its label, then the scope of `redhaven-tenant-contract`, then Tenantry's. The tests
/// of this file share it, so each test has labels of its own.
static SEEN: Mutex<Vec<(String, Current, Current)>> = Mutex::new(Vec::new());

/// Keeps both scopes under `label`, for a test to read with `seen`. A migration, a listener, a
/// seeder, and a job call it, where a panic wouldn't reach the test.
fn see(label: impl Into<String>) {
    let seen = (
        label.into(),
        redhaven_tenant_contract::current(),
        tenantry(),
    );
    SEEN.lock().unwrap().push(seen);
}

/// The scope that each `see` of `label` saw, after a check that both scopes held it each time.
fn seen(label: &str) -> Vec<Current> {
    let seen = SEEN.lock().unwrap();
    let of_the_label = seen.iter().filter(|(seen, ..)| seen == label);
    of_the_label
        .map(|(_, shared, own)| {
            assert_eq!(shared, own, "the two scopes differ at `{label}`");
            shared.clone()
        })
        .collect()
}

/// Both scopes at each statement that reaches the database from now on.
fn at_each_statement() -> Arc<Mutex<Vec<(String, Current, Current)>>> {
    let statements = Arc::new(Mutex::new(Vec::new()));
    db::listen({
        let statements = Arc::clone(&statements);
        move |query| {
            let seen = (
                query.sql.clone(),
                redhaven_tenant_contract::current(),
                tenantry(),
            );
            statements.lock().unwrap().push(seen);
        }
    });
    statements
}

/// Each scope that the statements ran in, once each, after a check that both scopes held it at
/// each statement. The framework reports the end of a transaction, a `COMMIT` or a `RELEASE
/// SAVEPOINT`, outside the work of the transaction, so its scope isn't in the list.
fn scopes_of(statements: &Mutex<Vec<(String, Current, Current)>>) -> Vec<Current> {
    let mut scopes: Vec<Current> = Vec::new();
    for (sql, shared, own) in statements.lock().unwrap().drain(..) {
        assert_eq!(shared, own, "the two scopes differ at `{sql}`");
        let ends_a_transaction = ["commit", "release savepoint"]
            .iter()
            .any(|end| sql.to_ascii_lowercase().starts_with(end));
        if !ends_a_transaction && !scopes.contains(&shared) {
            scopes.push(shared);
        }
    }
    scopes
}

#[test]
fn a_program_with_tenantry_has_a_tenancy_package() {
    assert!(TenantId::new("acme").is_ok());

    let tenancy = redhaven_tenant_contract::tenancy().expect("Tenantry submits its `Tenancy`");
    assert_eq!(tenancy.name(), "redhaven-tenantry");
}

/// The scope of the work, as `run` returns it.
async fn scope_of_the_work() -> laravel::Result<Current> {
    Ok(both())
}

#[laravel::test(app = common::create)]
async fn run_and_central_enter_both_scopes(_app: Application) -> laravel::Result<()> {
    assert_eq!(both(), Current::Outside);

    assert_eq!(run(7, scope_of_the_work).await?, tenant("7"));
    assert_eq!(both(), Current::Outside);
    assert_eq!(
        run(tenant_id("acme"), scope_of_the_work).await?,
        tenant("acme")
    );
    assert_eq!(both(), Current::Outside);
    assert_eq!(central(scope_of_the_work).await?, Current::Central);
    assert_eq!(both(), Current::Outside);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_innermost_scope_wins_in_both_until_it_ends(_app: Application) -> laravel::Result<()> {
    run(1, || async {
        assert_eq!(central(scope_of_the_work).await?, Current::Central);
        assert_eq!(both(), tenant("1"));
        assert_eq!(run(2, scope_of_the_work).await?, tenant("2"));
        assert_eq!(both(), tenant("1"));
        assert_eq!(run(1, scope_of_the_work).await?, tenant("1"));
        assert_eq!(both(), tenant("1"));
        let central_in_another_tenant = run(2, || central(scope_of_the_work));
        assert_eq!(central_in_another_tenant.await?, Current::Central);
        assert_eq!(both(), tenant("1"));
        Ok(())
    })
    .await?;
    assert_eq!(both(), Current::Outside);

    central(|| async {
        assert_eq!(
            run(tenant_id("acme"), scope_of_the_work).await?,
            tenant("acme")
        );
        assert_eq!(both(), Current::Central);
        assert_eq!(central(scope_of_the_work).await?, Current::Central);
        assert_eq!(both(), Current::Central);
        Ok::<_, laravel::Error>(())
    })
    .await?;
    assert_eq!(both(), Current::Outside);
    Ok(())
}

#[laravel::test(app = common::create)]
#[expect(
    clippy::disallowed_methods,
    reason = "the test checks what a task without `redhaven_tenantry::spawn` keeps"
)]
async fn only_tenantrys_spawn_carries_both_scopes(_app: Application) -> laravel::Result<()> {
    let spawned = || async {
        let carried = redhaven_tenantry::spawn(async { both() }).await?;
        let framework = laravel::task::spawn(async { both() }).await?;
        let plain = tokio::spawn(async { both() }).await?;
        Ok::<_, laravel::Error>([carried, framework, plain])
    };

    let outside = Current::Outside;
    assert_eq!(
        run(7, spawned).await?,
        [tenant("7"), outside.clone(), outside.clone()]
    );
    assert_eq!(
        central(spawned).await?,
        [Current::Central, outside.clone(), outside.clone()]
    );
    assert_eq!(
        spawned().await?,
        [outside.clone(), outside.clone(), outside]
    );
    Ok(())
}

#[derive(Queueable)]
struct SeeTheScopes {
    tenant_id: TenantId,
}

#[job]
impl SeeTheScopes {
    fn middleware(&self) -> impl IntoMiddleware {
        in_tenant(self.tenant_id.clone())
    }

    async fn handle(self) -> laravel::Result<()> {
        see(format!("job {}", self.tenant_id));
        central(|| async { see(format!("job {} central", self.tenant_id)) }).await;
        Ok(())
    }
}

#[laravel::test(app = common::create)]
async fn the_job_middleware_enters_both_scopes(app: Application) -> laravel::Result<()> {
    let job = SeeTheScopes {
        tenant_id: tenant_id("job-acme"),
    };

    app.job(job).await.assert_succeeded();
    assert_eq!(seen("job job-acme"), [tenant("job-acme")]);
    assert_eq!(seen("job job-acme central"), [Current::Central]);
    assert_eq!(both(), Current::Outside);
    Ok(())
}

async fn scopes() -> String {
    let (shared, own) = (redhaven_tenant_contract::current(), tenantry());
    if shared == own {
        format!("{shared:?}")
    } else {
        format!("redhaven-tenant-contract has {shared:?}, Tenantry has {own:?}")
    }
}

/// An application that finds each tenant by its domain, or by the header `X-Tenant`.
fn identifying() -> Application {
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .identify(by::header("X-Tenant"));
    common::configure()
        .with_env("CENTRAL_DOMAINS", "app.test")
        .with_providers(|providers| {
            providers.add(provider);
        })
        .with_routing(|routing, _| {
            routing
                .web(|route| {
                    route.get("/scopes", scopes);
                })
                .api(|route| {
                    route.get("/scopes", scopes);
                });
        })
        .refresh_database()
        .create()
}

#[laravel::test(app = identifying)]
async fn the_identify_middleware_enters_both_scopes(app: Application) -> laravel::Result<()> {
    tenants::create()
        .id(tenant_id("acme"))
        .domain("acme.test")
        .await?;
    let statements = at_each_statement();
    let acme = format!("{:?}", tenant("acme"));
    let central = format!("{:?}", Current::Central);

    for url in ["http://acme.test/scopes", "http://acme.test/api/scopes"] {
        assert_eq!(app.get(url).await.assert_ok().text(), acme);
    }
    let by_header = app.get("http://app.test/scopes").header("X-Tenant", "acme");
    assert_eq!(by_header.await.assert_ok().text(), acme);
    for url in ["http://app.test/scopes", "http://app.test/api/scopes"] {
        assert_eq!(app.get(url).await.assert_ok().text(), central);
    }
    app.get("http://nobody.test/scopes")
        .await
        .assert_not_found();

    assert_eq!(scopes_of(&statements), [Current::Central]);
    assert_eq!(both(), Current::Outside);
    Ok(())
}

redhaven_tenantry::tenant_migrations!(fn migrations_that_see = "tests/migrations/scopes");

async fn seeder() -> laravel::Result<()> {
    let tenant: String = redhaven_tenantry::id()?;
    see(format!("seeder {tenant}"));
    Ok(())
}

fn seeing(app: ApplicationBuilder) -> ApplicationBuilder {
    app.with_events(|events, _| {
        events.listen(async |event: Event<TenantEntered>| see(format!("entered {}", event.id)));
        events.listen(async |event: Event<TenantLeft>| see(format!("left {}", event.id)));
    })
}

/// An application with a database for each tenant, whose migration, seeder, and listeners see the
/// scopes.
fn with_databases_that_see() -> Application {
    let provider = TenantryServiceProvider::new()
        .tenant_database(migrations_that_see())
        .tenant_seeder("see", seeder);
    seeing(common::configure())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

#[laravel::test(app = with_databases_that_see)]
async fn create_migrations_and_listeners_run_in_both_scopes(
    app: Application,
) -> laravel::Result<()> {
    let statements = at_each_statement();

    tenants::create().id(tenant_id("seen")).await?;
    assert_eq!(both(), Current::Outside);
    assert_eq!(seen("entered seen"), [tenant("seen")]);
    assert_eq!(seen("left seen"), [tenant("seen")]);
    let migrations = seen("migration seen");
    assert!(migrations.iter().all(|scope| *scope == tenant("seen")));
    if std::env::var("TENANTRY_TEST_DATABASE").is_err() {
        assert_eq!(
            migrations.len(),
            1,
            "a new SQLite database runs each migration"
        );
    }
    let scopes = scopes_of(&statements);
    assert!(scopes.contains(&tenant("seen")), "{scopes:?}");
    assert!(scopes.contains(&Current::Central), "{scopes:?}");

    redhaven_tenantry::migrate(tenant_id("seen")).await?;
    assert_eq!(seen("entered seen").len(), 2);
    app.command("tenants:seed see").await.assert_successful();
    assert_eq!(seen("seeder seen"), [tenant("seen")]);
    let scopes = scopes_of(&statements);
    assert!(scopes.contains(&tenant("seen")), "{scopes:?}");
    assert_eq!(both(), Current::Outside);
    Ok(())
}

fn with_listeners_that_see() -> Application {
    seeing(common::configure()).create()
}

#[laravel::test(app = with_listeners_that_see)]
async fn the_listeners_of_work_that_ends_before_its_end_run_in_both_scopes(_app: Application) {
    {
        let mut dropped = std::pin::pin!(run(
            tenant_id("dropped-scope"),
            std::future::pending::<laravel::Result<()>>
        ));
        std::future::poll_fn(|context| {
            let _ = dropped.as_mut().poll(context);
            std::task::Poll::Ready(())
        })
        .await;
    }

    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert_eq!(seen("entered dropped-scope"), [tenant("dropped-scope")]);
    assert_eq!(seen("left dropped-scope"), [tenant("dropped-scope")]);
    assert_eq!(both(), Current::Outside);
}

/// An application in one database: the `tenants` table, and no database for each tenant.
fn in_one_database() -> Application {
    common::with_provider(TenantryServiceProvider::new().identify(by::domain()))
}

#[laravel::test(app = in_one_database)]
async fn each_statement_of_create_and_delete_runs_in_both_scopes(
    _app: Application,
) -> laravel::Result<()> {
    let statements = at_each_statement();

    tenants::create().id(tenant_id("acme")).await?;
    tenants::create().id(tenant_id("globex")).await?;
    run(tenant_id("globex"), || async {
        tenants::delete(tenant_id("acme")).await?;
        assert_eq!(both(), tenant("globex"));
        Ok(())
    })
    .await?;
    tenants::delete(tenant_id("globex")).await?;

    assert_eq!(scopes_of(&statements), [Current::Central]);
    assert_eq!(both(), Current::Outside);
    Ok(())
}

#[laravel::test(app = with_databases_that_see)]
async fn each_statement_of_a_delete_with_a_database_runs_in_both_scopes(
    _app: Application,
) -> laravel::Result<()> {
    laravel::storage::fake("local")?;
    laravel::storage::fake("public")?;
    tenants::create().id(tenant_id("gone")).await?;
    let statements = at_each_statement();

    tenants::delete(tenant_id("gone")).await?;

    let scopes = scopes_of(&statements);
    assert!(scopes.contains(&Current::Central), "{scopes:?}");
    for scope in scopes {
        assert!(
            [tenant("gone"), Current::Central].contains(&scope),
            "{scope:?}"
        );
    }
    assert_eq!(both(), Current::Outside);
    Ok(())
}

#[laravel::test(app = in_one_database)]
async fn each_statement_of_an_impersonation_runs_in_both_scopes(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    let statements = at_each_statement();

    let token = impersonation::start(tenant_id("acme"), 5, "/").await?;
    let finished = run(tenant_id("acme"), || async {
        let finished = impersonation::finish(&token).await;
        assert_eq!(both(), tenant("acme"));
        finished
    });
    assert_eq!(finished.await?.user_id, "5");

    assert_eq!(scopes_of(&statements), [Current::Central]);
    assert_eq!(both(), Current::Outside);
    Ok(())
}
