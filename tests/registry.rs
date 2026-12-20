mod common;

use common::tenant_id;

use common::{
    Note, Project, Ticket, assert_stopped, tenant_migrations, ticket_migrations, with_databases,
    with_provider,
};
use laravel::config::database::ConnectionConfig;
use laravel::config::filesystems::LocalDisk;
use laravel::db::{self, col, values};
use laravel::event::Event;
use laravel::model::create;
use laravel::str::Uuid;
use laravel::testing::prelude::*;
use laravel::{cache, event, storage};
use redhaven_tenantry::{
    Error, Tenant, TenantCreated, TenantDeleted, TenantEntered, TenantId, TenantModel, TenantTable,
    TenantUpdated, TenantryServiceProvider, by, central, key, migrate, path, run, scope, tenant,
    tenants,
};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

async fn notes() -> laravel::Result<u64> {
    Note::query().count().await
}

#[laravel::test(app = with_databases)]
async fn create_keeps_the_tenant_and_builds_its_database(_app: Application) -> laravel::Result<()> {
    let events = event::fake();

    let acme = tenants::create()
        .id(tenant_id("acme"))
        .domain("Acme.Example.com")
        .domain("acme.test")
        .data(json!({ "name": "Acme", "seats": 5 }))
        .await?;

    assert_eq!(acme.id, "acme");
    assert_eq!(acme.domains, ["acme.example.com", "acme.test"]);
    assert_eq!(acme.get::<String>("name").as_deref(), Some("Acme"));
    assert_eq!(acme.get::<u32>("seats"), Some(5));
    assert_eq!(acme.get::<u32>("name"), None);
    assert_eq!(acme.get::<String>("plan"), None);
    assert_eq!(tenants::find(tenant_id("acme")).await?, Some(acme.clone()));
    assert_eq!(run(tenant_id("acme"), notes).await?, 0);
    events.assert_dispatched_where::<TenantCreated>(|event| event.tenant == acme);
    Ok(())
}

/// On a server, a test never drops a database, and a new UUID would leave one in each run.
fn without_databases() -> Application {
    with_provider(TenantryServiceProvider::new().identify(by::domain()))
}

#[laravel::test(app = without_databases)]
async fn create_gives_a_tenant_a_new_uuid_without_an_id(_app: Application) -> laravel::Result<()> {
    let one = tenants::create().domain("one.test").await?;
    let two = tenants::create().await?;

    let version = |id: &TenantId| {
        id.as_str()
            .parse::<Uuid>()
            .map(|uuid| uuid.get_version_num())
    };
    assert_eq!((version(&one.id), version(&two.id)), (Ok(4), Ok(4)));
    assert_ne!(one.id, two.id);
    assert_eq!(tenants::for_domain("one.test").await?, Some(one.clone()));
    assert_eq!(run(&two.id, tenant).await?, two);
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn the_registry_finds_tenants_from_inside_a_tenant(_app: Application) -> laravel::Result<()> {
    let globex = tenants::create()
        .id(tenant_id("globex"))
        .domain("globex.test")
        .await?;
    let acme = tenants::create().id(tenant_id("acme")).await?;

    run(tenant_id("acme"), async || {
        assert_eq!(tenants::all().await?, [acme.clone(), globex.clone()]);
        assert_eq!(
            tenants::for_domain("GLOBEX.test").await?,
            Some(globex.clone())
        );
        assert_eq!(tenants::for_domain("acme.test").await?, None);
        assert_eq!(tenants::find(tenant_id("initech")).await?, None);
        assert_eq!(
            tenants::create().id(tenant_id("initech")).await?.data,
            json!({})
        );
        Ok::<_, laravel::Error>(())
    })
    .await?;

    assert_eq!(tenants::all().await?.len(), 3);
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn create_refuses_a_tenant_or_a_domain_that_exists(_app: Application) -> laravel::Result<()> {
    tenants::create()
        .id(tenant_id("acme"))
        .domain("acme.test")
        .await?;

    assert_stopped!(
        Error::TenantExists { .. },
        [tenants::create().id(tenant_id("acme"))]
    );
    assert_stopped!(
        Error::DomainTaken { .. },
        [tenants::create()
            .id(tenant_id("globex"))
            .domain("globex.test")
            .domain("acme.test")]
    );

    assert_eq!(tenants::all().await?.len(), 1);
    Ok(())
}

/// An application in which another create of the tenant `twin` wins while a create of it builds
/// the database, as another process can.
fn with_a_twin() -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(tenant_migrations());
    common::configure()
        .with_events(|events, _| {
            events.listen(async |event: Event<TenantEntered>| {
                if event.id == "twin" && tenants::find(tenant_id("twin")).await?.is_none() {
                    tenants::create().id(tenant_id("twin")).await?;
                }
                Ok(())
            });
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// The tenant that wins has the connection, so the create that loses keeps it.
#[laravel::test(app = with_a_twin)]
async fn a_create_that_another_create_wins_keeps_the_connection(
    _app: Application,
) -> laravel::Result<()> {
    assert_stopped!(
        Error::TenantExists { .. },
        [tenants::create().id(tenant_id("twin"))]
    );

    assert!(laravel::db::manager().connection("tenant_twin").is_ok());
    assert_eq!(run(tenant_id("twin"), notes).await?, 0);
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn tenant_returns_the_tenant_that_the_work_runs_as(_app: Application) -> laravel::Result<()> {
    let acme = tenants::create()
        .id(tenant_id("acme"))
        .data(json!({ "name": "Acme" }))
        .await?;

    assert_eq!(run(tenant_id("acme"), tenant).await?, acme);
    assert_stopped!(Error::NoTenant, [tenant(), central(tenant)]);
    assert_stopped!(
        Error::UnknownTenant { .. },
        [run(tenant_id("globex"), tenant)]
    );
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn up_and_down_of_a_tenant_already_so_succeed(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    tenants::up(tenant_id("acme")).await?;
    tenants::down(tenant_id("acme")).await?;
    tenants::down(tenant_id("acme")).await?;

    assert!(tenants::find_or_fail(tenant_id("acme")).await?.down);
    assert_stopped!(
        Error::UnknownTenant { .. },
        [
            tenants::up(tenant_id("globex")),
            tenants::down(tenant_id("globex"))
        ]
    );
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn delete_removes_the_tenant(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    storage::fake("public")?;
    tenants::create()
        .id(tenant_id("acme"))
        .domain("acme.test")
        .await?;
    let globex = tenants::create()
        .id(tenant_id("globex"))
        .domain("globex.test")
        .await?;
    let events = event::fake();

    tenants::delete(tenant_id("acme")).await?;

    assert_eq!(tenants::all().await?, [globex]);
    assert_eq!(tenants::for_domain("acme.test").await?, None);
    events.assert_dispatched_where::<TenantDeleted>(|event| event.tenant.id == "acme");
    assert_stopped!(
        Error::UnknownTenant { .. },
        [tenants::delete(tenant_id("acme"))]
    );

    // The domain is free again.
    tenants::create()
        .id(tenant_id("acme"))
        .domain("acme.test")
        .await?;
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn delete_removes_the_tenants_files_from_each_disk(_app: Application) -> laravel::Result<()> {
    let local = storage::fake("local")?;
    let public = storage::fake("public")?;
    tenants::create().id(tenant_id("acme")).await?;
    tenants::create().id(tenant_id("globex")).await?;
    run(tenant_id("acme"), || async {
        local.put(&path("photos/old.png"), "acme").await?;
        public.put(&path("logo.png"), "acme").await
    })
    .await?;
    run(tenant_id("globex"), || async {
        local.put(&path("photos/old.png"), "globex").await
    })
    .await?;

    tenants::delete(tenant_id("acme")).await?;

    // A new tenant with the same ID gets none of the files.
    tenants::create().id(tenant_id("acme")).await?;
    let seen = run(tenant_id("acme"), || async {
        Ok::<_, laravel::Error>((
            local.exists(&path("photos/old.png")).await?,
            public.exists(&path("logo.png")).await?,
        ))
    })
    .await?;
    assert_eq!(seen, (false, false));
    local
        .assert_contents("tenants/globex/photos/old.png", "globex")
        .await;
    Ok(())
}

/// The values of a tenant in a cache store that the tenants share, as `key` names them.
async fn cached() -> laravel::Result<[Option<String>; 2]> {
    Ok([
        cache::get(&key("greeting")).await?,
        cache::get(&key("plan")).await?,
    ])
}

/// The old tenant puts values, and a new tenant with its ID reads none of them.
async fn a_new_tenant_reads_none_of_the_values_of_a_deleted_one() -> laravel::Result<()> {
    storage::fake("local")?;
    storage::fake("public")?;
    tenants::create().id(tenant_id("acme")).await?;
    tenants::create().id(tenant_id("globex")).await?;
    run(tenant_id("acme"), || async {
        cache::put(&key("greeting"), "hello from the old acme", 10.minutes()).await?;
        cache::put(&key("plan"), "pro", 10.minutes()).await
    })
    .await?;
    run(tenant_id("globex"), || async {
        cache::put(&key("greeting"), "hello from globex", 10.minutes()).await
    })
    .await?;
    let kept = [
        Some("hello from the old acme".to_owned()),
        Some("pro".to_owned()),
    ];
    assert_eq!(run(tenant_id("acme"), cached).await?, kept);

    tenants::delete(tenant_id("acme")).await?;
    tenants::create().id(tenant_id("acme")).await?;

    assert_eq!(run(tenant_id("acme"), cached).await?, [None, None]);
    let globex = run(tenant_id("globex"), cached).await?;
    assert_eq!(globex, [Some("hello from globex".to_owned()), None]);
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn a_new_tenant_with_a_deleted_tenants_id_reads_none_of_its_cache_values(
    _app: Application,
) -> laravel::Result<()> {
    a_new_tenant_reads_none_of_the_values_of_a_deleted_one().await
}

#[laravel::test(app = without_databases)]
async fn in_one_database_a_new_tenant_with_a_deleted_tenants_id_reads_none_of_its_cache_values(
    _app: Application,
) -> laravel::Result<()> {
    a_new_tenant_reads_none_of_the_values_of_a_deleted_one().await
}

/// A tenant that an earlier version created has no generation, because the migration that adds
/// the column writes none.
#[laravel::test(app = without_databases)]
async fn a_tenant_without_a_generation_keeps_its_keys(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    storage::fake("public")?;
    let earlier = values! { id: "acme", data: &json!({}) };
    central(|| db::table("tenants").insert(earlier)).await?;
    let gate_of_the_migration = values! { id: "acme" };
    central(|| db::table("tenant_gates").insert(gate_of_the_migration)).await?;
    cache::put("tenant:acme:greeting", "hello from 0.7", 10.minutes()).await?;
    let greeting = || async { Ok(key("greeting")) };

    assert_eq!(
        run(tenant_id("acme"), greeting).await?,
        "tenant:acme:greeting"
    );
    let kept = run(tenant_id("acme"), cached).await?;
    assert_eq!(kept, [Some("hello from 0.7".to_owned()), None]);
    assert_eq!(
        run(tenant_id("globex"), greeting).await?,
        "tenant:globex:greeting",
        "an ID that the `tenants` table doesn't have gets no generation"
    );

    tenants::delete(tenant_id("acme")).await?;
    tenants::create().id(tenant_id("acme")).await?;
    assert_eq!(run(tenant_id("acme"), cached).await?, [None, None]);
    Ok(())
}

/// An application whose `TenantEntered` listener keeps the key that `key` gives, under the name
/// `entered:` and the tenant's ID.
fn with_a_listener_that_keeps_a_key() -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(tenant_migrations());
    common::configure()
        .with_events(|events, _| {
            events.listen(async |event: Event<TenantEntered>| -> laravel::Result<()> {
                let entered = format!("entered:{}", event.id);
                cache::put(&entered, key("greeting"), 10.minutes()).await
            });
        })
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// The work of a create, a migrate, and a run gets the same keys, and a run inside the run of
/// another tenant does too. A run in the same test before the create reads the row again after
/// it.
#[laravel::test(app = with_a_listener_that_keeps_a_key)]
async fn a_tenant_keeps_its_keys_from_its_create_on(_app: Application) -> laravel::Result<()> {
    let entered = || cache::get::<String>("entered:acme");
    let greeting = || async { Ok(key("greeting")) };
    tenants::create().id(tenant_id("globex")).await?;
    let before = run(tenant_id("acme"), greeting).await?;

    tenants::create().id(tenant_id("acme")).await?;
    let built = entered().await?;
    let ran = run(tenant_id("acme"), greeting).await?;
    migrate(tenant_id("acme")).await?;
    let migrated = entered().await?;
    let nested = run(tenant_id("globex"), || run(tenant_id("acme"), greeting)).await?;

    let generation = ran
        .strip_prefix("tenant:acme:")
        .and_then(|rest| rest.strip_suffix(":greeting"))
        .unwrap_or_default();
    assert_eq!(generation.len(), 26, "{ran}");
    assert!(
        generation
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    );
    assert_eq!([built, migrated], [Some(ran.clone()), Some(ran.clone())]);
    assert_eq!(nested, ran);
    assert_eq!(
        before, "tenant:acme:greeting",
        "the ID has no row before the create"
    );
    Ok(())
}

static REPORTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// An application whose database has no `tenants` table yet, as before its `migrate`. It keeps
/// each error that it reports in `REPORTED`. Its one connection keeps the tables that a test
/// makes.
fn without_the_tenants_table() -> Application {
    common::configure()
        .with_config(|config, _| {
            let mut empty = ConnectionConfig::new("sqlite::memory:");
            empty.max_connections = 1;
            config.database.add_connection("app", empty);
        })
        .with_errors(|errors, _| {
            errors.report_all(|error| REPORTED.lock().unwrap().push(format!("{error:#}")));
        })
        .with_providers(|providers| {
            providers.add(TenantryServiceProvider::new().identify(by::domain()));
        })
        .create()
}

/// Work as `acme` that keeps whether it ran in `ran`, and gives `key("greeting")`.
async fn greeting_of_acme(ran: &AtomicBool) -> laravel::Result<String> {
    let greeting = async || {
        ran.store(true, Ordering::SeqCst);
        Ok(key("greeting"))
    };
    run(tenant_id("acme"), greeting).await
}

#[laravel::test(app = without_the_tenants_table)]
async fn work_whose_generation_cant_be_read_fails_and_doesnt_run(
    _app: Application,
) -> laravel::Result<()> {
    let ran = AtomicBool::new(false);
    let error = greeting_of_acme(&ran).await.unwrap_err();

    assert!(format!("{error:#}").contains("tenant_gates"), "{error:#}");
    assert!(!ran.load(Ordering::SeqCst), "the work ran");
    let reported = REPORTED.lock().unwrap().clone();
    assert!(reported.is_empty(), "{reported:?}");
    Ok(())
}

/// An upgrade that hasn't run `migrate` has the `tenants` table of 0.7, without the `generation`
/// column and without `tenant_gates`. Each work of a tenant fails until `migrate` adds them. The
/// next run reads the generation again, from the gate.
#[laravel::test(app = without_the_tenants_table)]
async fn work_fails_until_migrate_adds_the_gates(_app: Application) -> laravel::Result<()> {
    let connection = acme_in_the_tenants_table_of_0_7().await?;
    let ran = AtomicBool::new(false);

    let error = greeting_of_acme(&ran).await.unwrap_err();
    assert!(format!("{error:#}").contains("generation"), "{error:#}");
    assert!(!ran.load(Ordering::SeqCst), "the work ran");

    migrate_the_tables_of_0_7(&connection).await?;
    let generation = || values! { generation: "01jf3k5f0v8xg1m7c9q2r4t6yw" };
    central(|| db::table("tenants").update(generation())).await?;
    central(|| db::table("tenant_gates").update(generation())).await?;
    assert_eq!(
        greeting_of_acme(&ran).await?,
        "tenant:acme:01jf3k5f0v8xg1m7c9q2r4t6yw:greeting"
    );
    assert!(ran.load(Ordering::SeqCst));
    Ok(())
}

/// On the tables of 0.7, a delete fails before it removes the tenant's row. In the `testing`
/// environment, the delete joins the test's transaction and takes the tenant down in its own
/// savepoint, so the tenant stays up. After `migrate` adds the generation and the gates, a second
/// delete removes the tenant.
#[laravel::test(app = without_the_tenants_table)]
async fn a_delete_fails_until_migrate_adds_the_generation_and_the_gates(
    _app: Application,
) -> laravel::Result<()> {
    let connection = acme_in_the_tenants_table_of_0_7().await?;

    let error = tenants::delete(tenant_id("acme")).await.unwrap_err();
    assert!(format!("{error:#}").contains("tenant_gates"), "{error:#}");
    let acme = tenants::find(tenant_id("acme")).await?;
    assert!(acme.is_some_and(|acme| !acme.down), "acme is gone or down");

    migrate_the_tables_of_0_7(&connection).await?;
    tenants::delete(tenant_id("acme")).await?;
    assert!(tenants::find(tenant_id("acme")).await?.is_none());
    Ok(())
}

/// Adds what `migrate` adds to the tables of 0.7: the `generation` column, and the gate of each
/// tenant, without a generation.
async fn migrate_the_tables_of_0_7(connection: &db::Connection) -> laravel::Result<()> {
    let migrated = connection.schema().alter("tenants", |table| {
        table.string("generation").length(26).nullable();
    });
    migrated.await?;
    let gates = connection.schema().create("tenant_gates", |table| {
        table.string("id").primary();
        table.string("generation").length(26).nullable();
    });
    gates.await?;
    let backfill = "INSERT INTO tenant_gates (id, generation) SELECT id, generation FROM tenants";
    central(|| connection.query(backfill).statement()).await?;
    Ok(())
}

/// Makes the tables of 0.7, whose `tenants` table has no `generation` column, with acme in it.
async fn acme_in_the_tenants_table_of_0_7() -> laravel::Result<db::Connection> {
    let connection = db::default_connection()?;
    let of_0_7 = connection.schema().create("tenants", |table| {
        table.string("id").primary();
        table.json("data");
        table.boolean("down").default(false);
        table.timestamp("created_at").use_current();
    });
    of_0_7.await?;
    let domains = connection.schema().create("domains", |table| {
        table.id();
        table.string("domain").unique();
        table.string("tenant_id").index();
    });
    domains.await?;
    let impersonations = connection
        .schema()
        .create("tenant_impersonations", |table| {
            table.string("token").primary();
            table.string("tenant_id").index();
        });
    impersonations.await?;
    central(|| db::table("tenants").insert(values! { id: "acme", data: &json!({}) })).await?;
    Ok(connection)
}

/// A file where the root of the disk `blocked` needs a directory, so the disk fails.
const BLOCK: &str = concat!(env!("CARGO_TARGET_TMPDIR"), "/blocked-disk");

fn with_a_blocked_disk() -> Application {
    let _ = std::fs::remove_dir_all(BLOCK);
    std::fs::write(BLOCK, "").unwrap();
    common::configure()
        .with_config(|config, _| {
            let root = format!("{BLOCK}/root");
            config.filesystems.add_disk("blocked", LocalDisk::new(root));
        })
        .with_providers(|providers| {
            providers.add(TenantryServiceProvider::new().tenant_database(tenant_migrations()));
        })
        .refresh_database()
        .create()
}

#[laravel::test(app = with_a_blocked_disk)]
async fn a_delete_that_fails_keeps_the_tenant_for_a_second_delete(
    _app: Application,
) -> laravel::Result<()> {
    let local = storage::fake("local")?;
    storage::fake("public")?;
    let acme = tenants::create()
        .id(tenant_id("acme"))
        .domain("acme.test")
        .await?;
    run(tenant_id("acme"), || async {
        local.put(&path("photos/old.png"), "acme").await
    })
    .await?;
    let events = event::fake();

    assert!(tenants::delete(tenant_id("acme")).await.is_err());

    // The ID isn't free while a disk can still hold the tenant's files. In the `testing`
    // environment, the delete joins the test's transaction, and takes the tenant down only in its
    // savepoint, after the files, so the tenant stays up.
    assert_eq!(tenants::find(tenant_id("acme")).await?, Some(acme.clone()));
    assert_stopped!(
        Error::TenantExists { .. },
        [tenants::create().id(tenant_id("acme"))]
    );
    events.assert_not_dispatched::<TenantDeleted>();

    std::fs::remove_file(BLOCK)?;
    tenants::delete(tenant_id("acme")).await?;

    assert_eq!(tenants::find(tenant_id("acme")).await?, None);
    events.assert_dispatched_where::<TenantDeleted>(|event| event.tenant.id == "acme");
    local.assert_missing("tenants/acme/photos/old.png").await;
    Ok(())
}

/// An application with one database. Its tenant tables have a tenant model or not, and a tenant
/// column of text or an integer: `projects`, `documents`, `tickets`, and `replies`. A reply refers
/// to its ticket, so the provider names `tickets` first, as a migration creates it first.
fn with_tenant_tables() -> Application {
    let documents = TenantTable::new("documents").column("team_id").key("uuid");
    let provider = TenantryServiceProvider::new()
        .identify(by::domain())
        .tenant_model::<Project>()
        .tenant_table(documents)
        .tenant_model::<Ticket>()
        .tenant_table("replies");
    common::configure()
        .with_migrations(ticket_migrations())
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

/// Writes a row of each tenant table for the current tenant, with its ID as the name. An integer
/// tenant column takes only an ID that is an integer as Rust writes it.
async fn write_rows() -> laravel::Result<()> {
    let name: String = redhaven_tenantry::id()?;
    if let Ok(team_id) = name.parse::<i64>()
        && team_id.to_string() == name
    {
        write_numbered_rows(&name, team_id).await?;
    }
    common::write_ticket().await
}

/// Writes a project and a document, whose tenant columns are integers.
async fn write_numbered_rows(name: &str, team_id: i64) -> laravel::Result<()> {
    create!(Project {
        user_id: 0,
        name: name.to_owned()
    })
    .await?;
    let document = values! { uuid: name, team_id: team_id, title: name };
    db::table("documents").insert(document).await?;
    Ok(())
}

/// The names in the rows of the current tenant: its projects, documents, tickets, and replies.
async fn rows() -> laravel::Result<[Vec<String>; 4]> {
    let documents = db::table("documents").filter(scope(col("team_id")));
    let replies = db::table("replies").filter(scope(col("tenant_id")));
    Ok([
        Project::ours()
            .order_by(Project::id)
            .pluck(Project::name)
            .await?,
        documents.order_by("uuid").pluck("title").await?,
        Ticket::ours()
            .order_by(Ticket::id)
            .pluck(Ticket::subject)
            .await?,
        replies.order_by("id").pluck("body").await?,
    ])
}

/// How many rows the four tenant tables hold, of every tenant.
async fn every_row() -> laravel::Result<[u64; 4]> {
    central(|| async {
        Ok([
            db::table("projects").count().await?,
            db::table("documents").count().await?,
            db::table("tickets").count().await?,
            db::table("replies").count().await?,
        ])
    })
    .await
}

#[laravel::test(app = with_tenant_tables)]
async fn a_new_tenant_with_the_id_of_a_deleted_one_reads_none_of_its_rows(
    _app: Application,
) -> laravel::Result<()> {
    storage::fake("local")?;
    storage::fake("public")?;
    tenants::create().id(7).await?;
    run(7, || write_numbered_rows("old", 7)).await?;

    tenants::delete(7).await?;
    tenants::create().id(7).await?;

    assert_eq!(run(7, rows).await?, <[Vec<String>; 4]>::default());
    Ok(())
}

#[laravel::test(app = with_tenant_tables)]
async fn delete_removes_the_rows_of_the_tenant_alone(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    storage::fake("public")?;
    for id in ["7", "07", "acme"].map(tenant_id) {
        tenants::create().id(&id).await?;
        run(&id, write_rows).await?;
    }
    let sevens = [(); 4].map(|()| vec!["7".to_owned()]);
    assert_eq!(every_row().await?, [1, 1, 3, 3]);

    // On an integer column, `07` would be the number 7, and those rows are the tenant `7`'s.
    tenants::delete(tenant_id("07")).await?;
    assert_eq!(every_row().await?, [1, 1, 2, 2]);
    assert_eq!(run(7, rows).await?, sevens);

    // PostgreSQL and MySQL fail a comparison of `acme` with an integer column.
    tenants::delete(tenant_id("acme")).await?;
    assert_eq!(every_row().await?, [1, 1, 1, 1]);
    assert_eq!(run(7, rows).await?, sevens);
    tenants::create().id(tenant_id("acme")).await?;
    let replies = || db::table("replies").filter(scope(col("tenant_id"))).count();
    let read = run(tenant_id("acme"), || async {
        Ok::<_, laravel::Error>((Ticket::ours().count().await?, replies().await?))
    });
    assert_eq!(read.await?, (0, 0));

    tenants::delete(7).await?;
    assert_eq!(every_row().await?, [0, 0, 0, 0]);
    Ok(())
}

/// In the `testing` environment, the delete runs on the test's connection, in the test's
/// transaction, so it runs once. A reply of `acme` refers to a ticket of `globex`, so the delete of
/// `globex` fails, and no second run could pass.
#[laravel::test(app = with_tenant_tables)]
async fn a_delete_in_the_testing_environment_runs_once(_app: Application) -> laravel::Result<()> {
    storage::fake("local")?;
    storage::fake("public")?;
    for id in ["acme", "globex"].map(tenant_id) {
        tenants::create().id(&id).await?;
        run(&id, write_rows).await?;
    }
    let refusing = "INSERT INTO replies (tenant_id, ticket_id, body) SELECT 'acme', MIN(id), \
                    'refusing' FROM tickets WHERE tenant_id = 'globex'";
    let application = db::default_connection()?;
    central(|| application.query(refusing).statement()).await?;
    let runs = Arc::new(AtomicUsize::new(0));
    db::listen({
        let runs = Arc::clone(&runs);
        move |query| {
            let sql = query.sql.to_lowercase();
            if sql.starts_with("select")
                && sql.contains("tenant_gates")
                && sql.contains("generation")
            {
                runs.fetch_add(1, Ordering::SeqCst);
            }
        }
    });

    let error = tenants::delete(tenant_id("globex"))
        .await
        .expect_err("the delete deleted a ticket that a reply refers to");

    assert!(db::is_foreign_key_violation(&error), "{error:#}");
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    Ok(())
}

/// On MySQL and MariaDB, the delete names the index that the catalogue gives it. When the
/// statement then meets no such index, error 1176, the delete deletes the rows without it, in the
/// same transaction. Here a temporary table `replies`, of the test's session, hides the table
/// from the statement and not from the catalogue, as an index that work drops between the read
/// and the statement.
#[laravel::test(app = with_tenant_tables)]
async fn a_delete_whose_index_is_gone_deletes_the_rows_without_it(
    _app: Application,
) -> laravel::Result<()> {
    let application = db::default_connection()?;
    if !matches!(
        application.driver(),
        db::Driver::MySql | db::Driver::MariaDb
    ) {
        return Ok(());
    }
    storage::fake("local")?;
    storage::fake("public")?;
    tenants::create().id(tenant_id("acme")).await?;
    let without_an_index = "CREATE TEMPORARY TABLE replies (id BIGINT PRIMARY KEY, tenant_id \
                            VARCHAR(255) NOT NULL, ticket_id BIGINT NOT NULL, body VARCHAR(255) \
                            NOT NULL)";
    let rows = "INSERT INTO replies VALUES (1, 'acme', 0, 'gone'), (2, 'globex', 0, 'kept')";
    central(|| async {
        application.query(without_an_index).statement().await?;
        application.query(rows).statement().await
    })
    .await?;
    let sent = Arc::new(Mutex::new(Vec::new()));
    db::manager().before_executing({
        let sent = Arc::clone(&sent);
        move |query| {
            if query.sql.to_lowercase().starts_with("delete") && query.sql.contains("replies") {
                sent.lock().unwrap().push(query.sql.to_lowercase());
            }
            Ok(())
        }
    });

    tenants::delete(tenant_id("acme")).await?;

    let sent = sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 2, "{sent:#?}");
    assert!(
        sent[0].contains("force index (`replies_tenant_id_index`)"),
        "{sent:#?}"
    );
    assert!(!sent[1].contains("force index"), "{sent:#?}");
    let left = central(|| db::table("replies").pluck::<String>("tenant_id"));
    assert_eq!(left.await?, ["globex"]);
    let dropped = "DROP TEMPORARY TABLE replies";
    central(|| application.query(dropped).statement()).await?;
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn a_tenant_changes_its_data_and_its_domains(_app: Application) -> laravel::Result<()> {
    tenants::create()
        .id(tenant_id("globex"))
        .domain("globex.test")
        .await?;
    tenants::create()
        .id(tenant_id("acme"))
        .domain("acme.test")
        .data(json!({ "plan": "free" }))
        .await?;
    let events = event::fake();

    let acme = tenants::update(tenant_id("acme"), |data| data["seats"] = json!(5)).await?;
    assert_eq!(acme.get::<String>("plan").as_deref(), Some("free"));
    assert_eq!(acme.get::<u32>("seats"), Some(5));
    events.assert_dispatched_where::<TenantUpdated>(|event| event.tenant == acme);

    let acme = tenants::add_domain(tenant_id("acme"), "Shop.Acme.test").await?;
    assert_eq!(acme.domains, ["acme.test", "shop.acme.test"]);
    assert_eq!(tenants::for_domain("shop.acme.test").await?, Some(acme));
    assert_stopped!(
        Error::DomainTaken { .. },
        [
            tenants::add_domain(tenant_id("acme"), "globex.test"),
            tenants::add_domain(tenant_id("acme"), "ACME.test"),
        ]
    );

    // A central domain serves the application itself.
    let add = async |domain: &str| {
        tenants::add_domain(tenant_id("acme"), domain)
            .await
            .map(drop)
    };
    let create = async |domain: &str| {
        tenants::create()
            .id(tenant_id("initech"))
            .domain(domain)
            .await
            .map(drop)
    };
    for domain in ["LOCALHOST", "localhost."] {
        assert_stopped!(Error::CentralDomain { .. }, [add(domain), create(domain)]);
    }
    // A domain is text that the host of a request can be.
    let not_hosts = [
        "",
        ".",
        "acme.test:8000",
        " acme.test",
        "acme.test\t",
        "a/b",
    ];
    let long_label = format!("{}.test", "a".repeat(64));
    let long_name = [&"a".repeat(63); 4].map(String::as_str).join(".");
    let not_names = [
        ".acme.test",
        "acme..test",
        "localhost..",
        &long_label,
        &long_name,
    ];
    for domain in not_hosts.into_iter().chain(not_names) {
        assert_stopped!(Error::InvalidDomain { .. }, [add(domain), create(domain)]);
    }
    assert_eq!(tenants::find(tenant_id("initech")).await?, None);

    // The dot that can end a full name isn't a part of the domain.
    let acme = tenants::add_domain(tenant_id("acme"), "Full.Acme.test.").await?;
    assert_eq!(
        acme.domains,
        ["acme.test", "shop.acme.test", "full.acme.test"]
    );
    assert_eq!(tenants::for_domain("FULL.acme.test.").await?, Some(acme));
    tenants::remove_domain(tenant_id("acme"), "full.acme.test.").await?;

    // A row that an earlier version stored as it was written can still go.
    let old = laravel::db::values! { domain: "Old.Acme.test.", tenant_id: "acme" };
    central(|| laravel::db::table("domains").insert(old)).await?;
    let acme = tenants::remove_domain(tenant_id("acme"), "Old.Acme.test.").await?;
    assert_eq!(acme.domains, ["acme.test", "shop.acme.test"]);

    // One call removes one row: the row with the text as written, when the tenant has it.
    let old = laravel::db::values! { domain: "Acme.Test.", tenant_id: "acme" };
    central(|| laravel::db::table("domains").insert(old)).await?;
    let acme = tenants::remove_domain(tenant_id("acme"), "Acme.Test.").await?;
    assert_eq!(acme.domains, ["acme.test", "shop.acme.test"]);

    // A tenant removes only its own domains.
    assert_stopped!(
        Error::UnknownDomain { .. },
        [tenants::remove_domain(tenant_id("acme"), "globex.test")]
    );
    assert_eq!(
        tenants::for_domain("globex.test").await?.unwrap().id,
        "globex"
    );
    let acme = tenants::remove_domain(tenant_id("acme"), "ACME.test").await?;
    assert_eq!(acme.domains, ["shop.acme.test"]);
    assert_eq!(tenants::for_domain("acme.test").await?, None);
    assert_eq!(tenants::find(tenant_id("acme")).await?, Some(acme));

    assert_stopped!(
        Error::UnknownTenant { .. },
        [
            tenants::update(tenant_id("initech"), |_| {}),
            tenants::add_domain(tenant_id("initech"), "initech.test"),
            tenants::remove_domain(tenant_id("initech"), "initech.test"),
        ]
    );
    Ok(())
}

fn with_small_pools() -> Application {
    let provider = TenantryServiceProvider::new().tenant_database(common::tenant_migrations());
    common::configure()
        .with_env("TENANT_DATABASE_MAX_CONNECTIONS", "2")
        .with_providers(|providers| {
            providers.add(provider);
        })
        .refresh_database()
        .create()
}

#[test]
#[should_panic(expected = "TENANT_DATABASE_MAX_CONNECTIONS")]
fn a_tenant_needs_a_connection() {
    let provider = TenantryServiceProvider::new().tenant_database(common::tenant_migrations());
    common::configure()
        .with_env("TENANT_DATABASE_MAX_CONNECTIONS", "0")
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create();
}

#[laravel::test(app = with_small_pools)]
async fn a_setting_limits_the_connections_of_a_tenant(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    run(tenant_id("acme"), notes).await?;

    let manager = laravel::db::manager();
    assert_eq!(manager.configuration("tenant_acme")?.max_connections, 2);
    assert_ne!(manager.configuration("app")?.max_connections, 2);
    Ok(())
}

#[laravel::test(app = with_databases)]
async fn work_as_an_unknown_tenant_leaves_no_connection(_app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    let registered = |name| laravel::db::manager().connection(name).is_ok();

    assert_eq!(run(tenant_id("acme"), notes).await?, 0);
    assert!(run(tenant_id("ghost"), notes).await.is_err());

    assert!(registered("tenant_acme"));
    assert!(!registered("tenant_ghost"));
    Ok(())
}

fn with_an_app_url() -> Application {
    common::configure()
        .with_env("APP_URL", "https://portal.example.com:8443")
        .create()
}

#[laravel::test(app = with_an_app_url)]
fn a_url_is_on_the_first_domain_of_the_tenant(_app: Application) {
    let tenant = |domains: &[&str]| Tenant {
        id: tenant_id("acme"),
        data: json!({}),
        domains: domains.iter().map(|domain| (*domain).to_owned()).collect(),
        down: false,
    };
    let acme = tenant(&["acme.test", "acme.example.com"]);

    assert_eq!(
        acme.url("/invoices?page=2").as_deref(),
        Some("https://acme.test:8443/invoices?page=2")
    );
    assert_eq!(
        acme.url("invoices").as_deref(),
        Some("https://acme.test:8443/invoices")
    );
    assert_eq!(acme.url("").as_deref(), Some("https://acme.test:8443"));
    assert_eq!(
        acme.url("https://portal.example.com:8443/invoices/5")
            .as_deref(),
        Some("https://acme.test:8443/invoices/5")
    );
    assert_eq!(
        acme.url("http://localhost").as_deref(),
        Some("https://acme.test:8443")
    );
    assert_eq!(
        tenant(&["acme"]).url("/invoices").as_deref(),
        Some("https://acme.portal.example.com:8443/invoices")
    );
    assert_eq!(tenant(&[]).url("/invoices"), None);
}

fn with_an_ipv6_app_url() -> Application {
    common::configure()
        .with_env("APP_URL", "http://[::1]")
        .create()
}

/// The colons of an IPv6 address in `APP_URL` start no port.
#[laravel::test(app = with_an_ipv6_app_url)]
fn a_url_takes_no_port_from_an_ipv6_address(_app: Application) {
    let acme = Tenant {
        id: tenant_id("acme"),
        data: json!({}),
        domains: vec!["acme.test".to_owned()],
        down: false,
    };

    assert_eq!(
        acme.url("/invoices").as_deref(),
        Some("http://acme.test/invoices")
    );
}

/// An application whose tenants name their own database in `data`.
fn with_connections() -> Application {
    let connection = |tenant: &Tenant| {
        let url: String = tenant
            .get("database")
            .expect("the tenant names its database");
        let mut connection = ConnectionConfig::new(url);
        connection.max_connections = 1;
        connection
    };

    with_provider(
        TenantryServiceProvider::new()
            .tenant_connection(connection)
            .tenant_database(common::tenant_migrations()),
    )
}

#[laravel::test(app = with_connections)]
async fn tenant_connection_gets_the_tenant(_app: Application) -> laravel::Result<()> {
    tenants::create()
        .id(tenant_id("acme"))
        .data(json!({ "database": "sqlite::memory:" }))
        .await?;

    assert_eq!(run(tenant_id("acme"), notes).await?, 0);
    Ok(())
}

#[laravel::test(app = with_connections)]
async fn a_tenant_whose_database_cannot_be_built_is_not_kept(
    _app: Application,
) -> laravel::Result<()> {
    let missing = json!({ "database": "sqlite:///tenantry/no/such/directory/acme.sqlite" });

    assert!(
        tenants::create()
            .id(tenant_id("acme"))
            .data(missing)
            .await
            .is_err()
    );

    assert_eq!(tenants::find(tenant_id("acme")).await?, None);
    Ok(())
}

#[laravel::test(app = with_connections)]
async fn work_as_a_tenant_that_does_not_exist_reaches_no_database(
    _app: Application,
) -> laravel::Result<()> {
    tenants::create()
        .id(tenant_id("acme"))
        .data(json!({ "database": "sqlite::memory:" }))
        .await?;

    assert!(run(tenant_id("globex"), notes).await.is_err());
    assert!(
        run(tenant_id("globex"), || laravel::db::table("tenants")
            .count())
        .await
        .is_err()
    );
    assert_eq!(run(tenant_id("acme"), notes).await?, 0);
    Ok(())
}
