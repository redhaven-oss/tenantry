mod common;

use common::tenant_id;

use common::{Note, tenant_migrations};
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, seeder, values};
use laravel::foundation::ApplicationBuilder;
use laravel::model::create;
use laravel::testing::prelude::*;
use redhaven_tenantry::{Tenant, TenantryServiceProvider, central, run, tenants};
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
