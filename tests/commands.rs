mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::tenant_id;

use common::{Note, tenant_migrations};
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, seeder, values};
use laravel::foundation::ApplicationBuilder;
use laravel::model::create;
use laravel::testing::prelude::*;
use redhaven_tenantry::{Tenant, TenantMigrations, TenantryServiceProvider, central, run, tenants};
use serde_json::json;

#[seeder]
async fn welcome() -> laravel::Result<()> {
    create!(Note { body: "Welcome" }).await?;
    Ok(())
}

/// The first seeder of the application, so `tenants:seed` runs it without a name.
#[seeder]
async fn database() -> laravel::Result<()> {
    create!(Note { body: "Database" }).await?;
    welcome().await?;
    welcome().await
}

/// Not a `#[seeder]`: a tenant seeder is any async function of this form.
async fn broken() -> laravel::Result<()> {
    create!(Note { body: "Broken" }).await?;
    Err(laravel::Error::msg("the seeder broke"))
}

fn app() -> Application {
    configure().refresh_database().create()
}

/// The application of [`app`], in the `production` environment. A test there can't refresh a
/// database, so the central database is a new SQLite database in memory.
fn in_production() -> Application {
    configure()
        .with_env("APP_ENV", "production")
        .with_config(|config, _| {
            let mut central = ConnectionConfig::new("sqlite::memory:");
            central.max_connections = 1;
            config.database.add_connection("app", central);
        })
        .create()
}

/// An application whose tenants can name their own database in `data`.
fn configure() -> ApplicationBuilder {
    let connection = |tenant: &Tenant| {
        let url = tenant
            .get("database")
            .unwrap_or("sqlite::memory:".to_owned());
        let mut connection = ConnectionConfig::new(url);
        connection.max_connections = 1;
        connection
    };
    let provider = TenantryServiceProvider::new()
        .tenant_database(tenant_migrations())
        .tenant_connection(connection)
        .tenant_seeder("database", database)
        .tenant_seeder("welcome", welcome)
        .tenant_seeder("broken", broken);

    common::configure().with_providers(|providers| {
        providers.add(provider);
    })
}

/// A tenant that is in the `tenants` table, and whose database isn't built.
async fn unbuilt(id: &str, data: serde_json::Value) -> laravel::Result<()> {
    central(|| db::table("tenants").insert(values! { id: id, data: &data })).await?;
    Ok(())
}

async fn notes() -> laravel::Result<Vec<String>> {
    Note::query().pluck(Note::body).await
}

#[laravel::test(app = app)]
async fn migrate_builds_the_databases_of_the_tenants_it_names(
    app: Application,
) -> laravel::Result<()> {
    unbuilt("acme", json!({})).await?;
    unbuilt("42", json!({})).await?;
    unbuilt("globex", json!({})).await?;

    app.command("tenants:migrate acme 42")
        .await
        .assert_successful()
        .assert_output_contains("Tenant `acme`: migrations ran: 1.")
        .assert_output_contains("Tenant `42`: migrations ran: 1.")
        .assert_output_missing("globex");

    assert_eq!(run(42, notes).await?, [""; 0]);
    assert!(run(tenant_id("globex"), notes).await.is_err());
    Ok(())
}

#[laravel::test(app = app)]
async fn migrate_without_an_id_migrates_every_tenant(app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    unbuilt("globex", json!({})).await?;

    app.command("tenants:migrate")
        .await
        .assert_successful()
        .assert_output_contains("Tenant `acme`: migrations ran: 0.")
        .assert_output_contains("Tenant `globex`: migrations ran: 1.");
    Ok(())
}

#[laravel::test(app = app)]
async fn migrate_refuses_a_tenant_that_does_not_exist(app: Application) -> laravel::Result<()> {
    unbuilt("acme", json!({})).await?;

    app.command("tenants:migrate acme 007")
        .await
        .assert_failed()
        .assert_error_output_contains("the tenant `007` doesn't exist")
        .assert_output_missing("acme");
    // Text that is no ID has the status 404, which a command doesn't show.
    app.command("tenants:migrate acme ACME")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("a tenant ID has 1 to 63 lower case letters")
        .assert_error_output_missing("404")
        .assert_output_missing("acme");

    assert!(run(tenant_id("acme"), notes).await.is_err());
    Ok(())
}

#[laravel::test(app = app)]
async fn a_tenant_that_fails_does_not_stop_the_others(app: Application) -> laravel::Result<()> {
    unbuilt(
        "acme",
        json!({ "database": "sqlite:///tenantry/no/such/directory/acme.sqlite" }),
    )
    .await?;
    unbuilt("globex", json!({})).await?;

    app.command("tenants:migrate")
        .await
        .assert_failed()
        .assert_output_contains("Tenant `globex`: migrations ran: 1.")
        .assert_error_output_contains("Tenant `acme`:")
        .assert_error_output_contains("The command failed for: acme.");
    Ok(())
}

#[laravel::test(app = app)]
async fn list_shows_the_tenants_and_their_domains(app: Application) -> laravel::Result<()> {
    app.command("tenants:list")
        .await
        .assert_successful()
        .assert_error_output_contains("The application has no tenants.");

    tenants::create()
        .id(tenant_id("acme"))
        .domain("acme.test")
        .domain("acme.example.com")
        .await?;
    tenants::create().id(tenant_id("globex")).await?;

    app.command("tenants:list")
        .await
        .assert_successful()
        .assert_output_contains("acme.test, acme.example.com")
        .assert_output_contains("globex");
    Ok(())
}

#[laravel::test(app = app)]
async fn seed_runs_a_seeder_as_each_tenant(app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    tenants::create().id(tenant_id("globex")).await?;
    tenants::create().id(tenant_id("initech")).await?;

    app.command("tenants:seed welcome --tenants=acme,globex")
        .await
        .assert_successful()
        .assert_output_contains("Tenant `acme`: seeded.");

    assert_eq!(run(tenant_id("acme"), notes).await?, ["Welcome"]);
    assert_eq!(run(tenant_id("globex"), notes).await?, ["Welcome"]);
    assert_eq!(run(tenant_id("initech"), notes).await?, [""; 0]);

    app.command("tenants:seed welcome")
        .await
        .assert_successful();
    assert_eq!(run(tenant_id("initech"), notes).await?, ["Welcome"]);
    Ok(())
}

#[laravel::test(app = app)]
async fn seed_without_a_name_runs_the_first_seeder(app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    app.command("tenants:seed")
        .await
        .assert_successful()
        .assert_output_contains("Tenant `acme`: seeded.");

    // `db:seed` would run `welcome` once. Here it runs once for each call.
    assert_eq!(
        run(tenant_id("acme"), notes).await?,
        ["Database", "Welcome", "Welcome"]
    );
    Ok(())
}

#[laravel::test(app = app)]
async fn seed_keeps_no_row_of_a_seeder_that_fails(app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;

    app.command("tenants:seed broken")
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("Tenant `acme`: the seeder broke")
        .assert_error_output_contains("The command failed for: acme.");

    assert_eq!(run(tenant_id("acme"), notes).await?, [""; 0]);
    Ok(())
}

#[laravel::test(app = in_production)]
async fn seed_names_the_seeders_before_it_asks(app: Application) -> laravel::Result<()> {
    app.command("migrate --force").await.assert_successful();
    tenants::create().id(tenant_id("acme")).await?;

    // A question here would get its default answer, no, and the command would end before it
    // names the seeders.
    app.command("tenants:seed missing")
        .await
        .assert_failed()
        .assert_error_output_contains(
            "no tenant seeder has the name `missing`; the tenant seeders are `database`, \
             `welcome`, `broken`",
        );
    Ok(())
}

#[laravel::test(app = common::with_databases)]
async fn seed_needs_a_tenant_seeder(app: Application) -> laravel::Result<()> {
    let no_seeder = "the application has no tenant seeder; give it one with \
                     `TenantryServiceProvider::tenant_seeder`";

    app.command("tenants:seed")
        .await
        .assert_failed()
        .assert_error_output_contains(no_seeder);
    app.command("tenants:seed welcome")
        .await
        .assert_failed()
        .assert_error_output_contains(no_seeder);
    Ok(())
}

#[laravel::test(app = in_production)]
async fn seed_in_production_asks_first_without_force(app: Application) -> laravel::Result<()> {
    app.command("migrate --force").await.assert_successful();
    tenants::create().id(tenant_id("acme")).await?;
    let question = "Are you sure you want to run this command?";

    app.command("tenants:seed welcome")
        .expects_confirmation(question, false)
        .await
        .assert_exit_code(1)
        .assert_error_output_contains("Command cancelled.");
    assert_eq!(run(tenant_id("acme"), notes).await?, [""; 0]);

    app.command("tenants:seed welcome")
        .expects_confirmation(question, true)
        .await
        .assert_successful();
    assert_eq!(run(tenant_id("acme"), notes).await?, ["Welcome"]);

    // With `--force`, the command asks nothing. A question here would get its default answer, no.
    app.command("tenants:seed welcome --force")
        .await
        .assert_successful();
    assert_eq!(run(tenant_id("acme"), notes).await?, ["Welcome", "Welcome"]);
    Ok(())
}

#[laravel::test(app = app)]
async fn down_and_up_change_the_tenants_that_they_name(app: Application) -> laravel::Result<()> {
    tenants::create().id(tenant_id("acme")).await?;
    tenants::create().id(tenant_id("globex")).await?;
    let down = async || {
        let tenants = tenants::all().await?;
        Ok::<_, laravel::Error>(tenants.iter().map(|tenant| tenant.down).collect::<Vec<_>>())
    };

    app.command("tenants:down acme")
        .await
        .assert_successful()
        .assert_output_contains("Tenant `acme`: down.");
    assert_eq!(down().await?, [true, false]);
    app.command("tenants:list")
        .await
        .assert_output_contains("down");

    app.command("tenants:down").await.assert_successful();
    assert_eq!(down().await?, [true, true]);

    app.command("tenants:up")
        .await
        .assert_successful()
        .assert_output_contains("Tenant `globex`: up.");
    assert_eq!(down().await?, [false, false]);

    app.command("tenants:down nobody")
        .await
        .assert_failed()
        .assert_error_output_contains("the tenant `nobody` doesn't exist");
    Ok(())
}

/// The second that `tenants:make-migration` writes in the name of each file of its tests.
const STAMP: &str = "2026_12_24_101112";

/// An application whose base path is a new folder of its own, `test`, so that
/// `tenants:make-migration` writes no file in this repository.
/// An application in a base path of its own, which holds the folder of `tenant_migrations` alone.
fn making(test: &str, migrations: TenantMigrations) -> Application {
    let base = base_of(test);
    if base.exists() {
        fs::remove_dir_all(&base).unwrap();
    }
    fs::create_dir_all(base.join("tests/migrations/tenant")).unwrap();
    let provider = TenantryServiceProvider::new().tenant_database(migrations);

    common::configure()
        .with_config(move |config, _| config.app.base_path.clone_from(&base))
        .with_providers(|providers| {
            providers.add(provider);
        })
        .create()
}

fn base_of(test: &str) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("make-migration")
        .join(test)
}

fn at_the_stamp(app: &Application) {
    app.travel_to(
        "2026-12-24T10:11:12Z"
            .parse::<laravel::time::Timestamp>()
            .unwrap(),
    );
}

/// The name and the text of each file in `folder`, in name order.
fn files_in(folder: &Path) -> Vec<(String, String)> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<(String, String)> = entries
        .map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            (name, fs::read_to_string(&path).unwrap())
        })
        .collect();
    files.sort();
    files
}

fn writes() -> Application {
    making("writes", tenant_migrations())
}

#[laravel::test(app = writes)]
async fn make_migration_writes_a_tenant_migration_in_the_folder_of_tenant_migrations(
    app: Application,
) -> laravel::Result<()> {
    at_the_stamp(&app);

    let path = format!("tests/migrations/tenant/{STAMP}_create_notes_table.rs");
    app.command("tenants:make-migration create_notes_table")
        .await
        .assert_successful()
        .assert_error_output_contains(&format!("Tenant migration created at `{path}`."))
        .assert_output_contains("Run `tenants:migrate` to run it on each tenant.");

    let folder = base_of("writes").join("tests/migrations/tenant");
    let created = "use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create(\"notes\", |table| {
            table.id();
            table.timestamps();
        })
        .await
}
";
    assert_eq!(
        files_in(&folder),
        [(format!("{STAMP}_create_notes_table.rs"), created.to_owned())]
    );
    Ok(())
}

fn parity() -> Application {
    making("parity", tenant_migrations())
}

/// Each case is the arguments of both commands. The framework's `make:migration` guesses the table
/// from the name, so the cases hold each form of name that it reads.
#[laravel::test(app = parity)]
async fn make_migration_writes_what_the_frameworks_make_migration_writes(
    app: Application,
) -> laravel::Result<()> {
    at_the_stamp(&app);
    let base = base_of("parity");
    let (theirs, ours) = (
        base.join("database/migrations"),
        base.join("tests/migrations/tenant"),
    );

    for arguments in [
        "create_notes_table",
        "create_notes",
        "create__table",
        "create_",
        "CreateNotesTable",
        "add_slug_to_posts_table",
        "add_slug_to_posts",
        "remove_slug_from_posts_table",
        "index_slug_in_posts_table",
        "move_a_from_b_in_c_table",
        "a_to_b_to_c",
        "a_to_b_table_to_c",
        "_to_posts_table",
        "drop_in_table",
        "plain",
        "tags --create=labels",
        "labels --table=tags",
        "create_x_table --table=y",
    ] {
        for folder in [&theirs, &ours] {
            if folder.exists() {
                fs::remove_dir_all(folder).unwrap();
            }
        }
        fs::create_dir_all(&ours).unwrap();

        app.command(&format!("make:migration {arguments}"))
            .await
            .assert_successful();
        app.command(&format!("tenants:make-migration {arguments}"))
            .await
            .assert_successful();

        let written = files_in(&ours);
        assert_eq!(written.len(), 1, "`{arguments}`: {written:?}");
        assert_eq!(written, files_in(&theirs), "`{arguments}`");
    }
    Ok(())
}

fn refusing() -> Application {
    making("refusing", tenant_migrations())
}

#[laravel::test(app = refusing)]
async fn make_migration_refuses_a_name_that_names_no_file_and_a_file_that_exists(
    app: Application,
) -> laravel::Result<()> {
    at_the_stamp(&app);

    app.command_args(["tenants:make-migration", "notes!"])
        .await
        .assert_failed()
        .assert_error_output_contains(
            "the migration name `notes!` can only have letters, digits, and `_`, as in \
             `create_notes_table`",
        );
    app.command("tenants:make-migration create_notes_table")
        .await
        .assert_successful();
    app.command("tenants:make-migration create_notes_table")
        .await
        .assert_failed()
        .assert_error_output_contains(&format!(
            "failed to write `tests/migrations/tenant/{STAMP}_create_notes_table.rs`"
        ));

    let folder = base_of("refusing").join("tests/migrations/tenant");
    assert_eq!(files_in(&folder).len(), 1);
    Ok(())
}

fn added() -> Application {
    let mut migrations = TenantMigrations::default();
    migrations.add(tenant_migrations());
    making("added", migrations)
}

#[laravel::test(app = added)]
async fn tenant_migrations_without_a_folder_take_the_folder_of_the_ones_they_add(
    app: Application,
) -> laravel::Result<()> {
    at_the_stamp(&app);

    app.command("tenants:make-migration create_notes_table")
        .await
        .assert_successful();

    let folder = base_of("added").join("tests/migrations/tenant");
    assert_eq!(files_in(&folder).len(), 1);
    Ok(())
}

fn unnamed() -> Application {
    making("unnamed", TenantMigrations::default())
}

#[laravel::test(app = unnamed)]
async fn make_migration_needs_tenant_migrations_from_tenant_migrations(
    app: Application,
) -> laravel::Result<()> {
    app.command("tenants:make-migration create_notes_table")
        .await
        .assert_failed()
        .assert_error_output_contains(
            "the tenant migrations name no folder; make them with \
             `redhaven_tenantry::tenant_migrations!`",
        );

    assert_eq!(
        files_in(&base_of("unnamed").join("tests/migrations/tenant")),
        []
    );
    Ok(())
}

redhaven_tenantry::tenant_migrations!(fn package_migrations = "tests/migrations/packages");

/// A package's tenant migrations keep their folder when the application's join them. That folder
/// is the package's, so the application has no such folder, and builds no migration of it.
fn package_first() -> Application {
    let mut migrations = package_migrations();
    migrations.add(tenant_migrations());
    making("package-first", migrations)
}

#[laravel::test(app = package_first)]
async fn make_migration_writes_no_folder_that_the_application_lacks(
    app: Application,
) -> laravel::Result<()> {
    at_the_stamp(&app);

    app.command("tenants:make-migration create_notes_table")
        .await
        .assert_failed()
        .assert_error_output_contains(&format!(
            "failed to write `tests/migrations/packages/{STAMP}_create_notes_table.rs`"
        ));

    let base = base_of("package-first");
    assert!(!base.join("tests/migrations/packages").exists());
    assert_eq!(files_in(&base.join("tests/migrations/tenant")), []);
    Ok(())
}
