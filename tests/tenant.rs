mod common;

use common::tenant_id;

use common::{Project, User, assert_stopped, names, seed, statements};
use laravel::db::values;
use laravel::event::Event;
use laravel::foundation::ApplicationBuilder;
use laravel::model::{create, row};
use laravel::queue::{IntoMiddleware, Queueable, job};
use laravel::testing::prelude::*;
use redhaven_tenantry::{
    Error, TenantCondition, TenantEntered, TenantId, TenantLeft, TenantModel,
    TenantryServiceProvider, central, channel, id, in_tenant, is, key, path, run, scope, tenants,
};
use serde_json::json;

/// The names of the current tenant's projects.
async fn ours() -> laravel::Result<Vec<String>> {
    let projects = Project::query().filter(scope(Project::tenant_id));
    projects.order_by(Project::id).pluck(Project::name).await
}

#[laravel::test(app = common::create)]
#[expect(
    clippy::disallowed_methods,
    reason = "the test checks what a task without `redhaven_tenantry::spawn` keeps"
)]
async fn id_returns_the_tenant_that_the_work_runs_as(_app: Application) -> laravel::Result<()> {
    assert_eq!(run(7, || async { id::<i64>() }).await?, 7);
    assert_eq!(
        run(tenant_id("acme"), || async { id::<String>() }).await?,
        "acme"
    );

    assert_stopped!(Error::NoTenant, [async { id::<i64>() }]);
    assert_stopped!(Error::NoTenant, [central(|| async { id::<i64>() })]);
    let spawned = async { laravel::task::spawn(async { id::<i64>() }).await? };
    assert_stopped!(Error::NoTenant, [run(7, || spawned)]);
    assert_stopped!(
        Error::MismatchedId { .. },
        [run(tenant_id("acme"), || async { id::<i64>() })]
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn scope_filters_on_the_tenant(_app: Application) -> laravel::Result<()> {
    seed().await?;

    assert_eq!(run(1, ours).await?, ["Alpha", "Beta"]);
    assert_eq!(run(2, ours).await?, ["Gamma"]);
    assert_eq!(central(ours).await?, ["Alpha", "Beta", "Gamma"]);
    Ok(())
}

/// An application without a tenant table, so that only `scope` keeps tenants apart.
fn unguarded() -> Application {
    common::configure().refresh_database().create()
}

#[laravel::test(app = unguarded)]
async fn scope_keeps_tenants_apart_without_the_guard(_app: Application) -> laravel::Result<()> {
    let taylor = seed().await?;

    assert_eq!(ours().await?, [""; 0]);
    assert_eq!(run(1, ours).await?, ["Alpha", "Beta"]);

    // `name` stands in for the column of a tenant with a text ID.
    let named = async || {
        let projects = Project::query().filter(scope(Project::name));
        projects.pluck(Project::name).await
    };
    let delta = row!(Project {
        tenant_id: 2,
        user_id: taylor.id,
        name: "delta"
    });
    Project::insert([delta]).await?;
    assert_eq!(run(tenant_id("delta"), named).await?, ["delta"]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn the_innermost_run_or_central_decides_the_tenant(_app: Application) -> laravel::Result<()> {
    seed().await?;

    run(1, || async {
        assert_eq!(run(2, ours).await?, ["Gamma"]);
        assert_eq!(central(ours).await?, ["Alpha", "Beta", "Gamma"]);
        assert_eq!(ours().await?, ["Alpha", "Beta"]);
        Ok::<_, laravel::Error>(())
    })
    .await?;
    central(|| async {
        assert_eq!(run(2, ours).await?, ["Gamma"]);
        assert_stopped!(Error::Unscoped { .. }, [run(2, || Project::query().get())]);
        Ok(())
    })
    .await
}

#[laravel::test(app = common::create)]
async fn tenants_that_run_at_the_same_time_stay_apart(_app: Application) -> laravel::Result<()> {
    seed().await?;

    let (first, second) = tokio::join!(run(1, ours), run(2, ours));
    assert_eq!(first?, ["Alpha", "Beta"]);
    assert_eq!(second?, ["Gamma"]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_relationship_filters_on_the_tenant(_app: Application) -> laravel::Result<()> {
    let taylor = seed().await?;
    let projects = async || {
        let projects = taylor.projects().order_by(Project::id);
        projects.pluck(Project::name).await
    };

    assert_eq!(run(1, &projects).await?, ["Alpha", "Beta"]);
    assert_eq!(run(2, projects).await?, ["Gamma"]);
    run(2, || async {
        let owners = User::query().has(User::projects).with(User::projects);
        let owners = owners.get().await?;
        assert_eq!(owners.len(), 1);
        assert_eq!(owners[0].projects.len(), 1);
        assert_eq!(owners[0].projects[0].name, "Gamma");
        Ok(())
    })
    .await
}

#[laravel::test(app = common::create)]
async fn a_query_built_outside_the_tenant_is_stopped(_app: Application) -> laravel::Result<()> {
    seed().await?;

    // The argument runs before `run` does, so `scope` sees no tenant.
    let outside = Project::query().filter(scope(Project::tenant_id));
    let error = run(1, || outside.get()).await.unwrap_err();
    assert!(
        matches!(
            error.downcast_ref(),
            Some(Error::Unscoped {
                condition: TenantCondition::NoRow,
                ..
            })
        ),
        "{error}"
    );
    let message = error.to_string();
    assert!(
        message.contains("a query built before `run` has it"),
        "{message}"
    );
    assert!(
        message.contains("build the query in the closure of `redhaven_tenantry::run`"),
        "{message}"
    );
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_query_built_in_one_tenant_and_run_in_another_is_stopped(
    _app: Application,
) -> laravel::Result<()> {
    let taylor = seed().await?;
    let statements = statements();
    let built = || async {
        Ok((
            Project::ours(),
            Project::query().filter(scope(Project::tenant_id)),
            taylor.projects(),
            User::query().has(User::projects),
        ))
    };

    let (ours, scoped, related, owners) = run(1, built).await?;
    assert_stopped!(
        Error::OtherTenant { .. },
        [
            run(2, || ours.get()),
            run(2, || scoped.count()),
            run(2, || related.get()),
            run(2, || owners.get()),
        ]
    );
    assert_eq!(*statements.lock().unwrap(), [""; 0]);

    let (ours, ..) = run(1, built).await?;
    let message = run(2, || ours.get()).await.unwrap_err().to_string();
    assert!(
        message.contains("a query built in one tenant and run in another names the first"),
        "{message}"
    );
    assert!(
        message.ends_with(
            "build the query in the closure of `redhaven_tenantry::run` with \
             `redhaven_tenantry::scope`, or run it in `redhaven_tenantry::central`"
        ),
        "{message}"
    );
    let (ours, ..) = run(1, built).await?;
    let names = run(1, || ours.order_by(Project::id).pluck(Project::name)).await?;
    assert_eq!(names, ["Alpha", "Beta"]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_creating_hook_gives_a_new_model_its_tenant(_app: Application) -> laravel::Result<()> {
    seed().await?;
    let delta = || {
        create!(Project {
            user_id: 2,
            name: "Delta"
        })
    };

    assert_eq!(run(2, &delta).await?.tenant_id, 2);
    assert_stopped!(Error::NoTenant, [delta()]);
    assert_eq!(names().await?, ["Alpha", "Beta", "Gamma", "Delta"]);
    assert_eq!(run(2, ours).await?, ["Gamma", "Delta"]);
    Ok(())
}

#[derive(Queueable)]
struct RenameProjects {
    tenant_id: Option<i64>,
    name: String,
}

#[job]
impl RenameProjects {
    async fn handle(self) -> laravel::Result<()> {
        let rename = async {
            let projects = Project::query().filter(scope(Project::tenant_id));
            projects.update().name(self.name).await
        };
        match self.tenant_id {
            Some(tenant_id) => run(tenant_id, || rename).await?,
            None => rename.await?,
        };
        Ok(())
    }
}

#[laravel::test(app = common::create)]
async fn a_job_runs_as_the_tenant_that_it_carries(app: Application) -> laravel::Result<()> {
    seed().await?;
    let rename = |tenant_id| RenameProjects {
        tenant_id,
        name: "Ours".to_owned(),
    };

    app.job(rename(Some(1))).await.assert_succeeded();
    assert_eq!(names().await?, ["Ours", "Ours", "Gamma"]);

    app.job(rename(None)).await.assert_failed_with::<Error>();
    assert_eq!(names().await?, ["Ours", "Ours", "Gamma"]);
    Ok(())
}

#[derive(Queueable)]
struct ArchiveProjects {
    tenant_id: TenantId,
}

#[job]
impl ArchiveProjects {
    fn middleware(&self) -> impl IntoMiddleware {
        in_tenant(self.tenant_id.clone())
    }

    async fn handle(self) -> laravel::Result<()> {
        let projects = Project::query().filter(scope(Project::tenant_id));
        projects.update().name("Archived").await?;
        Ok(())
    }
}

#[laravel::test(app = common::create)]
async fn the_job_middleware_runs_a_job_as_its_tenant(app: Application) -> laravel::Result<()> {
    seed().await?;
    let archive = ArchiveProjects {
        tenant_id: tenant_id("2"),
    };

    app.job(archive).await.assert_succeeded();
    assert_eq!(names().await?, ["Alpha", "Beta", "Archived"]);
    Ok(())
}

static HEARD: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn hear(event: &str, of: &str) {
    let tenant = id::<String>().unwrap_or_else(|_| "no tenant".to_owned());
    HEARD
        .lock()
        .unwrap()
        .push(format!("{event} {of} as {tenant}"));
}

/// What the listeners heard about the tenants `of`. The tests of this file share the listeners,
/// so each test has tenants of its own.
fn heard(of: &[&str]) -> Vec<String> {
    let about = |line: &&String| of.contains(&line.split(' ').nth(1).unwrap());
    HEARD
        .lock()
        .unwrap()
        .iter()
        .filter(about)
        .cloned()
        .collect()
}

fn listening(app: ApplicationBuilder) -> ApplicationBuilder {
    app.with_events(|events, _| {
        events.listen(async |event: Event<TenantEntered>| hear("entered", event.id.as_str()));
        events.listen(async |event: Event<TenantLeft>| hear("left", event.id.as_str()));
    })
}

fn with_listeners() -> Application {
    listening(common::configure()).create()
}

#[laravel::test(app = with_listeners)]
async fn a_listener_hears_work_enter_and_leave_a_tenant(_app: Application) -> laravel::Result<()> {
    let work = || async {
        hear("work", "7");
        Ok(())
    };
    run(tenant_id("acme"), || run(7, work)).await?;
    central(|| async {}).await;

    assert_eq!(
        heard(&["acme", "7"]),
        [
            "entered acme as acme",
            "entered 7 as 7",
            "work 7 as 7",
            "left 7 as 7",
            "left acme as acme",
        ]
    );
    Ok(())
}

#[laravel::test(app = with_listeners)]
async fn work_that_already_runs_as_the_tenant_enters_no_tenant(
    _app: Application,
) -> laravel::Result<()> {
    run(tenant_id("twice"), || {
        run(tenant_id("twice"), || {
            central(|| run(tenant_id("twice"), || async { Ok(()) }))
        })
    })
    .await?;

    assert_eq!(
        heard(&["twice"]),
        [
            "entered twice as twice",
            "entered twice as twice",
            "left twice as twice",
            "left twice as twice",
        ]
    );
    Ok(())
}

#[laravel::test(app = with_listeners)]
#[expect(
    clippy::disallowed_methods,
    reason = "the task holds a `run` that panics, so the test needs no tenant around it"
)]
async fn work_that_ends_before_its_end_still_leaves_its_tenant(_app: Application) {
    {
        let mut dropped = std::pin::pin!(run(
            tenant_id("dropped"),
            std::future::pending::<laravel::Result<()>>
        ));
        std::future::poll_fn(|context| {
            let _ = dropped.as_mut().poll(context);
            std::task::Poll::Ready(())
        })
        .await;
    }
    let panicked = laravel::task::spawn(run(tenant_id("panicked"), || async {
        panic!("the work fails") as laravel::Result<()>
    }));
    assert!(panicked.await.is_err());

    // The listeners of the work that didn't end run in a task of their own.
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    for tenant in ["dropped", "panicked"] {
        assert_eq!(
            heard(&[tenant]),
            [
                format!("entered {tenant} as {tenant}"),
                format!("left {tenant} as {tenant}")
            ]
        );
    }
}

#[laravel::test(app = with_listeners)]
#[expect(
    clippy::disallowed_methods,
    reason = "the test drops the work in a task outside the application"
)]
async fn work_dropped_outside_the_application_dispatches_nothing(_app: Application) {
    let mut work = Box::pin(run(
        tenant_id("abandoned"),
        std::future::pending::<laravel::Result<()>>,
    ));
    std::future::poll_fn(|context| {
        let _ = work.as_mut().poll(context);
        std::task::Poll::Ready(())
    })
    .await;

    // A task from `tokio::spawn` has no application, so the work has no listeners there.
    let dropped = tokio::spawn(async move { drop(work) });
    assert!(dropped.await.is_ok());
    assert_eq!(heard(&["abandoned"]), ["entered abandoned as abandoned"]);
}

fn with_listeners_and_databases() -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(common::tenant_migrations());
    listening(common::configure())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

#[laravel::test(app = with_listeners_and_databases)]
async fn the_migrations_of_a_tenant_run_as_the_tenant(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("built")).await?;

    assert_eq!(
        heard(&["built"]),
        ["entered built as built", "left built as built"]
    );
    Ok(())
}

/// What the listener's migrate of each tenant returned.
static RELISTENED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn with_a_listener_that_migrates() -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(common::tenant_migrations());
    common::configure()
        .with_events(|events, _| {
            events.listen(async |event: Event<TenantEntered>| {
                let migrated = redhaven_tenantry::migrate(&event.id).await;
                let result = migrated.as_ref().map(drop).map_err(ToString::to_string);
                RELISTENED
                    .lock()
                    .unwrap()
                    .push(format!("{}: {result:?}", event.id));
                migrated.map(drop)
            });
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

#[laravel::test(app = with_a_listener_that_migrates)]
async fn a_listener_can_migrate_the_tenant_that_work_enters(_app: Application) {
    let created = async { tenants::create().id(tenant_id("relisten")).await };
    let created = tokio::time::timeout(std::time::Duration::from_secs(10), created).await;

    let relisten = created.expect("the migrations wait for themselves");
    assert_eq!(relisten.unwrap().id, "relisten");
    assert_eq!(*RELISTENED.lock().unwrap(), ["relisten: Ok(())"]);
}

fn with_a_listener_that_creates() -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(common::tenant_migrations());
    common::configure()
        .with_events(|events, _| {
            events.listen(
                async |event: Event<TenantEntered>| match event.id.as_str() {
                    "outer" => tenants::create().id(tenant_id("inner")).await.map(drop),
                    _ => Ok(()),
                },
            );
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

#[laravel::test(app = with_a_listener_that_creates)]
async fn a_listener_of_a_create_can_create_a_tenant(_app: Application) -> laravel::Result<()> {
    let created = async { tenants::create().id(tenant_id("outer")).await };
    let created = tokio::time::timeout(std::time::Duration::from_secs(10), created).await;

    created.expect("the creates wait for each other")?;
    assert!(tenants::find(tenant_id("inner")).await?.is_some());
    Ok(())
}

redhaven_tenantry::tenant_migrations!(fn migrations_that_migrate = "tests/migrations/migrating");

fn with_a_migration_that_migrates() -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(migrations_that_migrate());
    common::with_provider(provider)
}

#[laravel::test(app = with_a_migration_that_migrates)]
async fn a_migration_cannot_migrate_a_tenant(_app: Application) -> laravel::Result<()> {
    let created = async { tenants::create().id(tenant_id("migrating")).await };
    let created = tokio::time::timeout(std::time::Duration::from_secs(10), created).await;

    let error = created
        .expect("the migration waits for itself")
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("the migrations hold the lock on their tenant's database"),
        "{error}"
    );
    assert_eq!(tenants::find(tenant_id("migrating")).await?, None);
    assert!(
        laravel::db::manager()
            .connection("tenant_migrating")
            .is_err()
    );
    Ok(())
}

redhaven_tenantry::tenant_migrations!(fn migrations_that_delete = "tests/migrations/deleting");

fn with_a_migration_that_deletes() -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(migrations_that_delete());
    common::with_provider(provider)
}

/// Work that held the lock on one tenant's database and waited for another's could wait for a
/// process that waits for it. Inside a lock, only a tenant's migrations run.
#[laravel::test(app = with_a_migration_that_deletes)]
async fn a_migration_cannot_delete_a_tenant(_app: Application) -> laravel::Result<()> {
    let id = tenant_id("deleting");
    let row = values! { id: id.as_str(), data: &json!({}) };
    central(|| laravel::db::table("tenants").insert(row)).await?;

    assert_stopped!(
        Error::MigratesInMigration,
        [redhaven_tenantry::migrate(&id)]
    );
    let tenant = tenants::find(&id).await?.expect("the tenant stays");
    assert!(!tenant.down);
    Ok(())
}

redhaven_tenantry::tenant_migrations!(fn migrations_that_rebuild = "tests/migrations/rebuilding");

/// An application in which each tenant's database has the tenant table `memos`.
fn with_a_tenant_table_in_each_database() -> Application {
    let provider = TenantryServiceProvider::new()
        .tenant_database(migrations_that_rebuild())
        .tenant_table("memos");
    common::with_provider(provider)
}

#[laravel::test(app = with_a_tenant_table_in_each_database)]
async fn a_tenant_migration_changes_a_tenant_table_in_central(
    _app: Application,
) -> laravel::Result<()> {
    let id = tenant_id("rebuilt");
    tenants::create().id(&id).await?;

    // The change and the row are in the tenant's database, which the migration's `tx` holds in
    // `central` too.
    let read = async || {
        let memos = laravel::db::table("memos").filter(scope(laravel::db::col("tenant_id")));
        let memos = memos.pluck::<String>("body").await?;
        let columns = laravel::db::default_connection()?
            .schema()
            .columns("memos")
            .await?;
        let body = columns.iter().find(|column| column.name == "body");
        Ok::<_, laravel::Error>((memos, body.is_some_and(|body| body.nullable)))
    };
    assert_eq!(run(&id, read).await?, (vec!["rebuilt".to_owned()], true));
    let central_memos = central(|| async {
        laravel::db::default_connection()?
            .schema()
            .has_table("memos")
            .await
    });
    assert!(!central_memos.await?);
    Ok(())
}

/// Wakes the test when the listener that never ends starts.
static LISTENING: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn with_a_listener_that_never_ends() -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(common::tenant_migrations());
    common::configure()
        .with_events(|events, _| {
            events.listen(async |_: Event<TenantEntered>| {
                LISTENING.notify_one();
                std::future::pending::<laravel::Result<()>>().await
            });
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// The create ends while its listener waits, not while it waits for a query. A query that ends
/// before its end closes its connection, and the next connection to `sqlite::memory:` gets a new,
/// empty database.
#[laravel::test(app = with_a_listener_that_never_ends)]
async fn a_create_that_ends_before_its_end_keeps_no_tenant(
    _app: Application,
) -> laravel::Result<()> {
    let created = tenants::create()
        .id(tenant_id("unbuilt"))
        .domain("unbuilt.test");
    let created = tokio::select! {
        created = created => Some(created),
        () = LISTENING.notified() => None,
    };

    assert!(created.is_none(), "the listener ends");
    assert_eq!(tenants::find(tenant_id("unbuilt")).await?, None);
    assert_eq!(tenants::for_domain("unbuilt.test").await?, None);
    assert!(laravel::db::manager().connection("tenant_unbuilt").is_err());
    Ok(())
}

#[laravel::test(app = common::create)]
async fn migrate_needs_a_tenant_database(_app: Application) -> laravel::Result<()> {
    assert_stopped!(Error::NoTenantDatabase, [redhaven_tenantry::migrate(1)]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn spawn_keeps_the_tenant(_app: Application) -> laravel::Result<()> {
    let spawned = || async { redhaven_tenantry::spawn(async { id::<i64>() }).await? };

    assert_eq!(run(7, spawned).await?, 7);
    assert_stopped!(Error::NoTenant, [central(spawned), spawned()]);

    seed().await?;
    let projects = || async { redhaven_tenantry::spawn(ours()).await? };
    assert_eq!(run(2, projects).await?, ["Gamma"]);
    assert_eq!(central(projects).await?, ["Alpha", "Beta", "Gamma"]);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn an_id_keeps_its_text(_app: Application) -> laravel::Result<()> {
    assert_eq!(
        run(tenant_id("007"), || async { id::<String>() }).await?,
        "007"
    );
    assert_eq!(run(tenant_id("007"), || async { id::<i64>() }).await?, 7);
    assert_eq!(run(7, || async { id::<String>() }).await?, "7");
    Ok(())
}

#[laravel::test(app = common::create)]
fn an_id_that_cannot_name_a_database_is_refused(_app: Application) -> laravel::Result<()> {
    let long = "a".repeat(64);
    for id in [
        "",
        "a b",
        "x?host=evil.invalid",
        "../acme",
        "acme.sqlite",
        &long,
    ] {
        let error = id.parse::<TenantId>().unwrap_err();
        assert!(matches!(error, Error::InvalidId), "{id}: {error}");
        assert!(id.is_empty() || !error.to_string().contains(id), "{error}");
        // A job that carries the ID reads it back through the same check.
        assert!(
            serde_json::from_value::<TenantId>(json!(id)).is_err(),
            "{id}"
        );
    }
    assert_eq!(TenantId::new(&"a".repeat(63))?.as_str().len(), 63);
    Ok(())
}

#[laravel::test(app = common::create)]
fn an_id_reads_and_writes_as_its_text(_app: Application) -> laravel::Result<()> {
    let acme = tenant_id("acme");
    assert_eq!(serde_json::to_value(&acme)?, json!("acme"));
    assert_eq!(serde_json::from_value::<TenantId>(json!("acme"))?, acme);
    assert_eq!(TenantId::from(-7), tenant_id("-7"));
    assert_eq!(TenantId::from(&acme), acme);
    assert_eq!(acme.to_string(), "acme");
    assert_eq!(AsRef::<str>::as_ref(&acme), "acme");
    assert!(acme == "acme" && acme != "globex");
    Ok(())
}

#[laravel::test(app = common::create)]
fn run_and_central_add_little_to_the_size_of_a_future(_app: Application) {
    let plain = size_of_val(&ours());

    assert!(size_of_val(&run(1, ours)) < plain, "run");
    assert!(size_of_val(&central(ours)) < plain, "central");
    assert!(size_of_val(&run(1, || central(ours))) < plain, "nested");
}

#[laravel::test(app = common::create)]
async fn key_and_path_belong_to_the_tenant(_app: Application) -> laravel::Result<()> {
    assert_eq!(
        run(tenant_id("acme"), || async { Ok(key("settings")) }).await?,
        "tenant:acme:settings"
    );
    assert_eq!(
        run(7, || async { Ok(path("photos/leak.png")) }).await?,
        "tenants/7/photos/leak.png"
    );
    assert_eq!(
        run(tenant_id("acme"), || async { Ok(path("/photos")) }).await?,
        "tenants/acme/photos"
    );

    assert_eq!(central(|| async { key("settings") }).await, "settings");
    assert_eq!(key("settings"), "settings");
    assert_eq!(path("photos"), "photos");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_channel_belongs_to_the_tenant(_app: Application) -> laravel::Result<()> {
    assert_eq!(
        run(tenant_id("acme"), || async { Ok(channel("orders.5")) }).await?,
        "tenants.acme.orders.5"
    );
    assert_eq!(central(|| async { channel("orders.5") }).await, "orders.5");
    assert_eq!(channel("orders.5"), "orders.5");
    Ok(())
}

#[laravel::test(app = common::create)]
async fn is_checks_the_tenant_that_the_work_runs_as(_app: Application) -> laravel::Result<()> {
    assert!(run(tenant_id("acme"), || async { Ok(is("acme")) }).await?);
    assert!(run(7, || async { Ok(is(7) && is("7")) }).await?);

    assert!(!run(tenant_id("acme"), || async { Ok(is("globex")) }).await?);
    assert!(!central(|| async { is("acme") }).await);
    assert!(!is("acme"));
    Ok(())
}

fn with_a_listener_that_fails() -> Application {
    common::configure()
        .with_events(|events, _| {
            events.listen(async |_: Event<TenantEntered>| -> laravel::Result<()> {
                Err(Error::NoTenantDatabase.into())
            });
        })
        .create()
}

#[laravel::test(app = with_a_listener_that_fails)]
async fn a_listener_that_fails_doesnt_stop_the_work(_app: Application) -> laravel::Result<()> {
    assert_eq!(run(tenant_id("acme"), || async { Ok(7) }).await?, 7);
    Ok(())
}
