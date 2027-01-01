//! The Rust examples of `README.md`, each in a test or in code that a test boots. A context around
//! an example, such as a model or a route, is what an application would have.

use laravel::auth::{Authenticatable, RememberToken};
use laravel::config::database::ConnectionConfig;
use laravel::foundation::ApplicationBuilder;
use laravel::hash::PasswordHash;
use laravel::model::{Faker, IntoCreate, Users, create, factory};
use laravel::testing::prelude::*;
use redhaven_tenantry::{TenantModel, TenantryServiceProvider, by};

laravel::db::migrations!(fn migrations = "database/migrations");
redhaven_tenantry::tenant_migrations!(fn tenant_migrations = "database/migrations/tenant");
redhaven_tenantry::tenant_migrations!(fn package_migrations = "database/migrations/package");

use laravel::model::model;

#[redhaven_tenantry::tenant_model]
#[model]
pub struct Project {
    pub id: i64,
    pub tenant_id: String,
    pub name: String,
}

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub email: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
}

#[factory(User)]
pub struct UserFactory;

impl UserFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<User> {
        create!(User {
            name: fake.name(),
            email: fake.email(),
            password: "password"
        })
    }
}

#[factory(Project)]
pub struct ProjectFactory;

impl ProjectFactory {
    fn definition(fake: &mut Faker) -> impl IntoCreate<Project> {
        create!(Project { name: fake.name() })
    }
}

/// The settings of a test, on `builder`: an application with an empty SQLite database.
fn testing(builder: ApplicationBuilder) -> Application {
    builder
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_migrations(migrations())
        .with_config(|config, _| {
            let mut memory = ConnectionConfig::new("sqlite::memory:");
            memory.max_connections = 1;
            config.database.default = "postgres".into();
            config.database.add_connection("postgres", memory);
        })
        .refresh_database()
        .create()
}

/// An application with `provider`.
fn with(provider: TenantryServiceProvider) -> Application {
    testing(Application::configure().with_providers(|providers| {
        providers.add(provider);
    }))
}

/// An application with `provider` and the routes of `routes`.
fn with_routes(provider: TenantryServiceProvider, routes: fn(&mut Router)) -> Application {
    testing(
        Application::configure()
            .with_providers(|providers| {
                providers.add(provider);
            })
            .with_auth(|auth, _| {
                auth.session::<Users<User>>();
            })
            .with_routing(move |routing, _| {
                routing.web(routes);
            }),
    )
}

/// An application with one database.
fn one_database() -> Application {
    with(
        TenantryServiceProvider::new()
            .identify(by::domain())
            .tenant_model::<Project>(),
    )
}

mod installation {
    use super::*;

    fn configure() -> ApplicationBuilder {
        use redhaven_tenantry::{TenantryServiceProvider, by};

        Application::configure().with_providers(|providers| {
            providers.add(
                TenantryServiceProvider::new()
                    .identify(by::domain()) // find the tenant of each request
                    .tenant_model::<Project>(), // a shared table with a `tenant_id`
            );
        })
    }

    fn app() -> Application {
        testing(configure())
    }

    #[laravel::test(app = app)]
    async fn running_work_in_the_application_of_the_installation(
        _app: Application,
    ) -> laravel::Result<()> {
        use redhaven_tenantry::{TenantId, central, run};

        for id in ["acme", "globex"] {
            let id: TenantId = id.parse()?;
            redhaven_tenantry::tenants::create().id(&id).await?;
            run(&id, || Project::factory().create()).await?;
        }

        let acme: TenantId = "acme".parse()?;
        let projects = run(&acme, || Project::ours().get()).await?;
        let total = central(|| Project::query().count()).await?;

        assert_eq!(projects.len(), 1);
        assert_eq!(total, 2);
        Ok(())
    }

    #[test]
    fn the_readme_makes_each_folder_of_tenant_migrations_before_it_names_the_folder() {
        let readme = include_str!("../../README.md");
        let named: Vec<_> = readme
            .match_indices("tenant_migrations = \"")
            .filter_map(|(at, _)| Some((at, readme[at..].split('"').nth(1)?)))
            .collect();

        assert_ne!(named.len(), 0);
        for (at, folder) in named {
            assert!(
                readme[..at].contains(&format!("\nmkdir -p {folder}\n")),
                "README.md names `{folder}` in `tenant_migrations!`, and no step before it makes \
                 the folder, so a new application doesn't compile. Add a ```sh block with \
                 `mkdir -p {folder}` before it.",
            );
        }
    }
}

mod finding_the_tenant_of_a_request {
    use super::*;

    mod dashboard {
        pub async fn show() -> &'static str {
            "the dashboard"
        }
    }

    fn routes(route: &mut Router) {
        use redhaven_tenantry::require_tenant;

        route.middleware(require_tenant).group(|route| {
            route.get("/dashboard", dashboard::show);
        });
    }

    use redhaven_tenantry::{Resolver, Tenant, TenantId, tenants};

    struct ByApiKey;

    impl Resolver for ByApiKey {
        async fn resolve(&self, request: &Request) -> laravel::Result<Option<Tenant>> {
            let Some((tenant, _secret)) = request
                .header("x-api-key")
                .and_then(|key| key.split_once('.'))
            else {
                return Ok(None);
            };

            tenants::find_or_fail(tenant.parse::<TenantId>()?)
                .await
                .map(Some)
        }
    }

    fn app() -> Application {
        with_routes(TenantryServiceProvider::new().identify(ByApiKey), routes)
    }

    #[laravel::test(app = app)]
    async fn a_key_names_its_tenant(app: Application) -> laravel::Result<()> {
        tenants::create().id("acme".parse::<TenantId>()?).await?;

        let dashboard = |key: &str| app.get("/dashboard").header("x-api-key", key);
        dashboard("acme.secret").await.assert_ok();
        dashboard("globex.secret").await.assert_not_found();
        dashboard("ACME.secret").await.assert_not_found();
        app.get("/dashboard").await.assert_not_found();
        Ok(())
    }
}

mod the_tenants {
    use super::*;

    #[laravel::test(app = one_database)]
    async fn a_tenant_from_create_to_delete(_app: Application) -> laravel::Result<()> {
        use redhaven_tenantry::{TenantId, tenants};

        let id: TenantId = "acme".parse()?;
        let acme = tenants::create()
            .id(&id)
            .domain("acme.example.com")
            .data(json!({ "name": "Acme", "plan": "pro" }))
            .await?;

        let name: Option<String> = acme.get("name");

        tenants::all().await?;
        tenants::find(&id).await?; // Option<Tenant>
        tenants::find_or_fail(&id).await?; // a 404 without the tenant
        tenants::for_domain("acme.example.com").await?; // Option<Tenant>

        tenants::add_domain(&id, "shop.acme.com").await?;
        tenants::remove_domain(&id, "acme.example.com").await?;
        tenants::update(&id, |data| data["plan"] = json!("pro")).await?;

        tenants::delete(&id).await?;

        assert_eq!(name.as_deref(), Some("Acme"));
        assert_eq!(tenants::all().await?.len(), 0);
        Ok(())
    }

    use laravel::event::{Event, listener};
    use redhaven_tenantry::{TenantCreated, run, tenants};

    #[listener]
    pub async fn add_the_first_user(event: Event<TenantCreated>) -> laravel::Result<()> {
        run(&event.tenant.id, || User::factory().create()).await?;

        Ok(())
    }

    fn app() -> Application {
        testing(
            Application::configure()
                .with_providers(|providers| {
                    providers.add(TenantryServiceProvider::new().identify(by::domain()));
                })
                .with_events(|events, _| {
                    events.discover(env!("CARGO_CRATE_NAME"));
                }),
        )
    }

    #[laravel::test(app = app)]
    async fn a_tenant_without_an_id_of_your_own(_app: Application) -> laravel::Result<()> {
        let tenant = tenants::create().domain("acme.example.com").await?;

        assert_eq!(tenant.id.to_string().len(), 36);
        assert_eq!(User::query().count().await?, 1);
        Ok(())
    }

    #[laravel::test(app = one_database)]
    async fn maintenance(_app: Application) -> laravel::Result<()> {
        let acme = tenants::create().await?;

        tenants::down(&acme.id).await?;
        tenants::up(&acme.id).await?;

        assert!(!tenants::find_or_fail(&acme.id).await?.down);
        Ok(())
    }
}

mod impersonating {
    use super::*;

    use laravel::auth::Auth;
    use redhaven_tenantry::{TenantId, impersonation, tenants};

    /// On the central application: send the admin to the tenant, as the user.
    pub async fn store(
        Params((tenant, user_id)): Params<(String, i64)>,
    ) -> laravel::Result<Redirect> {
        let tenant: TenantId = tenant.parse()?;
        let token = impersonation::start(&tenant, user_id, "/dashboard").await?;
        let tenant = tenants::find_or_fail(tenant).await?;

        Ok(Redirect::to(
            tenant
                .url(&format!("/impersonate/{token}"))
                .unwrap_or_default(),
        ))
    }

    /// On the tenant: log the user in.
    pub async fn show(
        Params(token): Params<String>,
        auth: Auth<User>,
    ) -> laravel::Result<Redirect> {
        let impersonation = impersonation::finish(&token).await?;
        let user = User::find_or_fail(impersonation.user_id.parse::<i64>()?).await?;
        auth.login(&user).await?;

        Ok(Redirect::to(impersonation.redirect))
    }

    fn app() -> Application {
        with_routes(
            TenantryServiceProvider::new().identify(by::domain()),
            |route| {
                route.get("/as/{tenant}/{user}", store);
                route.get("/impersonate/{token}", show);
            },
        )
    }

    #[laravel::test(app = app)]
    async fn the_admin_becomes_the_user(app: Application) -> laravel::Result<()> {
        let acme: TenantId = "acme".parse()?;
        tenants::create().id(&acme).domain("acme.test").await?;
        let user = User::factory().create().await?;

        let sent = app.get(format!("/as/acme/{}", user.id)).await;
        let link = sent.header("location").unwrap_or_default().to_owned();
        assert!(link.starts_with("http://acme.test/impersonate/"), "{link}");
        app.get(link).await.assert_redirect_to("/dashboard");
        Ok(())
    }
}

mod the_tenant_tables {
    use super::*;
    use redhaven_tenantry::run;

    fn provider() -> TenantryServiceProvider {
        use redhaven_tenantry::TenantryServiceProvider;

        TenantryServiceProvider::new().tenant_model::<Project>()
    }

    fn tables() -> TenantryServiceProvider {
        use redhaven_tenantry::{TenantTable, TenantryServiceProvider};

        TenantryServiceProvider::new()
            .tenant_table("projects")
            .tenant_table(TenantTable::new("documents").column("team_id").key("uuid"))
    }

    fn app() -> Application {
        with(provider())
    }

    #[laravel::test(app = app)]
    async fn the_query_of_the_current_tenant(_app: Application) -> laravel::Result<()> {
        let id = run(7, || create!(Project { name: "Alpha" })).await?.id;

        run(7, async || {
            use redhaven_tenantry::TenantModel;

            let projects = Project::ours().order_by(Project::id).get().await?;
            let project = Project::ours().find_or_fail(id).await?;

            assert_eq!(projects.len(), 1);
            assert_eq!(project.tenant_id, "7");
            Ok(())
        })
        .await
    }

    #[test]
    fn a_table_without_a_model() {
        let _app = with(tables());
    }
}

mod queries {
    use super::*;
    use redhaven_tenantry::{Error, Tenant, run, tenants};

    async fn in_the_closure(tenant: &Tenant) -> laravel::Result<()> {
        run(&tenant.id, || Project::ours().get()).await?;

        // This query was built before `run`, so `ours` saw no tenant, and the query fails.
        let query = Project::ours();
        run(&tenant.id, || query.get()).await?;

        // This query was built in tenant 1, so it names tenant 1, and it fails in tenant 2.
        let query = run(1, || async { Ok(Project::ours()) }).await?;
        run(2, || query.get()).await?;
        Ok(())
    }

    #[laravel::test(app = one_database)]
    async fn a_query_built_before_run_fails(_app: Application) -> laravel::Result<()> {
        let tenant = tenants::create().await?;

        let error = in_the_closure(&tenant).await.unwrap_err();
        assert!(matches!(error.downcast_ref(), Some(Error::Unscoped { .. })));
        Ok(())
    }
}

mod relationships {
    use super::*;
    use laravel::model::HasMany;

    #[model]
    pub struct User {
        pub id: i64,
        #[has_many(filter = Project::scope())]
        pub projects: HasMany<Project>,
        #[has_many(filter = Project::scope() & Project::name.ne("Archived"))]
        pub active_projects: HasMany<Project>,
    }

    #[redhaven_tenantry::tenant_model]
    #[model]
    pub struct Project {
        pub id: i64,
        pub tenant_id: i64,
        pub user_id: i64,
        pub name: String,
    }
}

mod new_models {
    use super::*;
    use laravel::model::{Draft, Hooks};
    use redhaven_tenantry::{run, tenants};

    #[redhaven_tenantry::tenant_model]
    #[model(hooks)]
    pub struct Project {
        pub id: i64,
        pub tenant_id: String,
        pub name: String,
        pub locale: String,
    }

    #[redhaven_tenantry::hooks]
    impl Hooks for Project {
        async fn creating(project: &mut Draft<Self>) -> laravel::Result<()> {
            // `tenant_id` is set here.
            let tenant = redhaven_tenantry::tenant().await?;
            project.set(
                Project::locale,
                tenant.get("locale").unwrap_or("en".to_owned()),
            );

            Ok(())
        }
    }

    fn app() -> Application {
        with(
            TenantryServiceProvider::new()
                .identify(by::domain())
                .tenant_model::<Project>(),
        )
    }

    #[laravel::test(app = app)]
    async fn a_hook_of_your_own(_app: Application) -> laravel::Result<()> {
        let data = json!({ "locale": "nl" });
        tenants::create().id(7).data(data).await?;

        let project = run(7, || create!(Project { name: "Alpha" })).await?;

        assert_eq!(project.tenant_id, "7");
        assert_eq!(project.locale, "nl");
        Ok(())
    }
}

mod the_guard {
    use super::*;
    use redhaven_tenantry::{run, tenants};

    mod projects {
        use super::*;
        use redhaven_tenantry::Ours;

        // GET /projects/{project}
        pub async fn show(project: Ours<Project>) -> Json<Project> {
            Json(project.into_inner())
        }
    }

    fn routes(route: &mut Router) {
        route.scope_bindings().group(|route| {
            // Any project of the tenant, not only the user's.
            route
                .get("/users/{user}/projects/{project}", projects::show)
                .without_scoped_bindings();
        });
    }

    fn app() -> Application {
        with_routes(
            TenantryServiceProvider::new()
                .identify(by::domain())
                .tenant_model::<Project>(),
            routes,
        )
    }

    #[laravel::test(app = app)]
    async fn a_handler_takes_a_project_of_the_tenant(app: Application) -> laravel::Result<()> {
        let acme = tenants::create().domain("acme.test").await?;
        tenants::create().domain("globex.test").await?;
        let id = run(&acme.id, || Project::factory().create()).await?.id;

        let show = |host: &str| app.get(format!("http://{host}/users/1/projects/{id}"));
        show("acme.test").await.assert_ok();
        show("globex.test").await.assert_not_found();
        Ok(())
    }
}

mod tenant_keys {
    use super::*;
    use redhaven_tenantry::{TenantId, run};

    use laravel::model::model;
    use redhaven_tenantry::TenantKey;

    #[redhaven_tenantry::tenant_model]
    #[model]
    pub struct Board {
        pub id: TenantKey,
        pub tenant_id: String,
        pub name: String,
    }

    #[redhaven_tenantry::tenant_model]
    #[model]
    pub struct Label {
        pub id: TenantKey,
        pub tenant_id: String,
    }

    #[redhaven_tenantry::tenant_model]
    #[model]
    pub struct Ticket {
        pub id: TenantKey,
        pub tenant_id: String,
    }

    fn provider() -> TenantryServiceProvider {
        use redhaven_tenantry::{TenantTable, TenantryServiceProvider};

        TenantryServiceProvider::new()
            .tenant_model::<Label>()
            .tenant_model::<Ticket>()
            .tenant_table(TenantTable::join("label_ticket", ["label_id", "ticket_id"]))
    }

    fn app() -> Application {
        with(provider().tenant_model::<Board>())
    }

    #[laravel::test(app = app)]
    async fn a_new_key_starts_with_its_tenant(_app: Application) -> laravel::Result<()> {
        let acme: TenantId = "acme".parse()?;

        let board = run(&acme, || create!(Board { name: "Roadmap" })).await?;

        assert!(board.id.to_string().starts_with("acme."));
        Ok(())
    }
}

mod a_database_for_each_tenant {
    use super::*;
    use redhaven_tenantry::{TenantId, central, run, tenants};

    fn provider() -> TenantryServiceProvider {
        TenantryServiceProvider::new().tenant_database(tenant_migrations())
    }

    fn on_a_server_of_its_own() -> TenantryServiceProvider {
        TenantryServiceProvider::new()
            .tenant_database(tenant_migrations())
            .tenant_connection(|tenant| {
                let host: String = tenant.get("database_host").unwrap_or("db".to_owned());
                ConnectionConfig::new(format!("postgres://app@{host}/tenant_{}", tenant.id))
            })
    }

    fn beside_tenant_tables() -> TenantryServiceProvider {
        use laravel::model::model;

        #[redhaven_tenantry::tenant_model]
        #[model(connection = "postgres")]
        pub struct Ticket {
            pub id: i64,
            pub tenant_id: String,
            pub subject: String,
        }

        TenantryServiceProvider::new()
            .tenant_database(tenant_migrations())
            .tenant_model::<Ticket>()
    }

    fn with_a_package() -> TenantryServiceProvider {
        let mut migrations = tenant_migrations();
        migrations.add(package_migrations());
        TenantryServiceProvider::new().tenant_database(migrations)
    }

    fn with_seeders() -> TenantryServiceProvider {
        use laravel::db::seeder;

        #[seeder]
        pub async fn database() -> laravel::Result<()> {
            roles().await
        }

        #[seeder]
        pub async fn roles() -> laravel::Result<()> {
            // ...
            Ok(())
        }

        TenantryServiceProvider::new()
            .tenant_seeder("database", database)
            .tenant_seeder("roles", roles)
    }
    #[model]
    pub struct Note {
        pub id: i64,
        pub body: String,
    }

    fn app() -> Application {
        with(provider())
    }

    #[laravel::test(app = app)]
    async fn a_note_in_the_database_of_a_tenant(app: Application) -> laravel::Result<()> {
        let acme: TenantId = "acme".parse()?;
        tenants::create().id(&acme).await?;
        run(&acme, || create!(Note { body: "Hello" })).await?;

        app.assert_database_count("notes", 1)
            .connection("tenant_acme")
            .await;
        Ok(())
    }

    fn app_with_a_ticket() -> Application {
        with(beside_tenant_tables())
    }

    #[laravel::test(app = app_with_a_ticket)]
    async fn a_ticket_beside_the_database_of_a_tenant(app: Application) -> laravel::Result<()> {
        tenants::create().await?;

        central(|| app.assert_database_count("tickets", 0)).await;
        Ok(())
    }

    fn app_with_a_package() -> Application {
        with(with_a_package())
    }

    #[laravel::test(app = app_with_a_package)]
    async fn the_migrations_of_a_package_run_too(app: Application) -> laravel::Result<()> {
        let tenant = tenants::create().await?;

        app.assert_database_count("activity", 0)
            .connection(format!("tenant_{}", tenant.id))
            .await;
        Ok(())
    }

    fn app_with_seeders() -> Application {
        with(with_seeders().identify(by::domain()))
    }

    #[laravel::test(app = app_with_seeders)]
    async fn the_seeders_have_names(app: Application) {
        app.command("tenants:seed roles").await.assert_successful();
        app.command("tenants:seed users").await.assert_failed();
    }

    fn app_on_servers() -> Application {
        with(on_a_server_of_its_own())
    }

    #[laravel::test(app = app_on_servers)]
    async fn a_database_on_a_server_of_its_own(app: Application) {
        app.command("tenants:list").await.assert_successful();
    }
}

mod cache_redis_files_and_urls {
    use super::*;
    use laravel::http::UploadedFile;
    use laravel::http::client::Attachment;
    use laravel::http::middleware::Throttle;
    use laravel::{cache, redis};
    use redhaven_tenantry::{run, tenants};

    pub struct Invoice {
        pub id: i64,
    }

    mod invoices {
        pub async fn show() {}
    }

    mod uploads {
        pub async fn store() {}
    }

    #[laravel::input]
    #[validate(anyone)]
    pub struct NewPhoto {
        photo: UploadedFile,
    }

    pub async fn store(
        Params(id): Params<i64>,
        Valid(form): Valid<NewPhoto>,
    ) -> laravel::Result<()> {
        keep_apart(form.photo, Invoice { id }).await
    }

    async fn keep_apart(photo: UploadedFile, invoice: Invoice) -> laravel::Result<()> {
        use redhaven_tenantry::{key, path, tenant};

        cache::put(&key("greeting"), "hello", 10.minutes()).await?; // "tenant:acme:01jf3k5f0v8xg1m7c9q2r4t6yw:greeting"
        redis::incr(key("visits"), 1).await?; // "tenant:acme:01jf3k5f0v8xg1m7c9q2r4t6yw:visits"
        photo.store(path("photos")).await?; // "tenants/acme/photos"

        // In a job or a command, `route!` builds from `APP_URL`, which no tenant serves.
        let link = route!(invoices::show, invoice.id)?;
        let link = tenant().await?.url(&link); // Some("https://acme.example.com/invoices/5")

        assert!(link.is_some());
        Ok(())
    }

    fn routes(route: &mut Router) {
        route
            .post("/uploads", uploads::store)
            .middleware(redhaven_tenantry::throttle(
                "uploads",
                Throttle::per_minute(60),
            ));
        route.get("/invoices/{invoice}", invoices::show);
        route.post("/invoices/{invoice}/photo", store);
    }

    fn app() -> Application {
        let provider = TenantryServiceProvider::new().identify(by::domain());
        with_routes(provider, routes)
    }

    #[laravel::test(app = app)]
    async fn each_tenant_has_a_count_of_its_own(app: Application) -> laravel::Result<()> {
        tenants::create().domain("acme.test").await?;
        tenants::create().domain("globex.test").await?;

        for _ in 0..60 {
            app.post("http://acme.test/uploads").await.assert_ok();
        }
        app.post("http://acme.test/uploads")
            .await
            .assert_status(429);
        app.post("http://globex.test/uploads").await.assert_ok();
        app.get("http://acme.test/invoices/5").await.assert_ok();
        Ok(())
    }

    fn app_without_redis() -> Application {
        let provider = TenantryServiceProvider::new().identify(by::domain());
        with_routes(provider, routes)
    }

    /// No test has a Redis server, so the example stops at its Redis line.
    #[laravel::test(app = app_without_redis)]
    async fn a_value_of_a_tenant_has_the_key_of_the_tenant(
        app: Application,
    ) -> laravel::Result<()> {
        let acme = tenants::create().domain("acme.test").await?;

        app.post("http://acme.test/invoices/5/photo")
            .attach("photo", Attachment::fake_image("anvil.png", 1, 1))
            .await
            .assert_server_error();

        let greeting = run(&acme.id, async || {
            cache::get::<String>(&redhaven_tenantry::key("greeting")).await
        });
        assert_eq!(greeting.await?.as_deref(), Some("hello"));
        assert_eq!(cache::get::<String>("greeting").await?, None);
        Ok(())
    }
}

mod broadcast_channels {
    use super::*;
    use laravel::broadcast::{self, Channels};
    use laravel::event::Event;
    use redhaven_tenantry::{TenantId, run};

    #[model]
    pub struct Order {
        pub id: i64,
        pub user_id: i64,
    }

    async fn ship(order_id: i64) -> laravel::Result<()> {
        #[derive(Event)]
        #[event(broadcast(private = "tenants.{tenant_id}.orders.{order_id}"))]
        pub struct OrderShipped {
            pub tenant_id: String,
            pub order_id: i64,
        }

        OrderShipped {
            tenant_id: redhaven_tenantry::id()?,
            order_id,
        }
        .dispatch()
        .await?;
        Ok(())
    }

    async fn progress(export_id: i64) -> laravel::Result<()> {
        use redhaven_tenantry::channel;

        broadcast::private(channel(format!("exports.{export_id}"))) // "tenants.acme.exports.9"
            .send("export.progress", json!({ "percent": 75 }))
            .await?;
        Ok(())
    }

    pub fn routes(channel: &mut Channels) {
        channel.private("tenants.{tenant}.orders.{order}", order);
    }

    async fn order(
        Params((tenant, order)): Params<(String, i64)>,
        user: Authenticated<User>,
    ) -> laravel::Result<bool> {
        Ok(redhaven_tenantry::is(&tenant)
            && Order::query()
                .filter(Order::id.eq(order) & Order::user_id.eq(user.id))
                .exists()
                .await?)
    }

    fn app() -> Application {
        testing(
            Application::configure()
                .with_providers(|providers| {
                    providers.add(TenantryServiceProvider::new().identify(by::domain()));
                })
                .with_auth(|auth, _| {
                    auth.session::<Users<User>>();
                })
                .with_routing(|routing, _| {
                    routing.channels(routes);
                }),
        )
    }

    #[laravel::test(app = app)]
    async fn a_broadcast_names_its_tenant(_app: Application) -> laravel::Result<()> {
        let acme: TenantId = "acme".parse()?;
        let broadcasts = broadcast::fake();

        run(&acme, || ship(5)).await?;
        run(&acme, || progress(9)).await?;

        let shipped = broadcasts.broadcast_named("OrderShipped");
        assert_eq!(shipped[0].channels, ["private-tenants.acme.orders.5"]);
        let progress = broadcasts.broadcast_named("export.progress");
        assert_eq!(progress[0].channels, ["private-tenants.acme.exports.9"]);
        Ok(())
    }
}

mod queued_jobs {
    use super::*;
    use laravel::queue::{IntoMiddleware, Queueable, job};
    use redhaven_tenantry::{TenantId, run};

    async fn dispatch() -> laravel::Result<()> {
        #[derive(Queueable)]
        pub struct ArchiveProjects {
            pub tenant_id: redhaven_tenantry::TenantId,
        }

        #[job]
        impl ArchiveProjects {
            fn middleware(&self) -> impl IntoMiddleware {
                redhaven_tenantry::in_tenant(self.tenant_id.clone())
            }

            async fn handle(self) -> laravel::Result<()> {
                Project::ours().update().name("Archived").await?;

                Ok(())
            }
        }

        ArchiveProjects {
            tenant_id: redhaven_tenantry::id()?,
        }
        .dispatch()
        .await?;
        Ok(())
    }

    #[laravel::test(app = one_database)]
    async fn a_job_runs_as_its_tenant(_app: Application) -> laravel::Result<()> {
        let acme: TenantId = "acme".parse()?;
        run(&acme, || Project::factory().create()).await?;

        run(&acme, dispatch).await?;

        let names = run(&acme, || Project::ours().pluck(Project::name)).await?;
        assert_eq!(names, ["Archived"]);
        Ok(())
    }
}

mod testing_an_application {
    use super::*;
    use laravel::storage;
    use redhaven_tenantry::{TenantId, central, run, tenants};

    async fn projects() -> laravel::Result<Json<Vec<Project>>> {
        Ok(Json(Project::ours().get().await?))
    }

    fn app() -> Application {
        with_routes(
            TenantryServiceProvider::new()
                .identify(by::domain())
                .tenant_model::<Project>(),
            |route| {
                route.get("/api/projects", projects);
            },
        )
    }

    #[laravel::test(app = app)]
    async fn a_request_of_a_tenant(app: Application) -> laravel::Result<()> {
        let acme: TenantId = "acme".parse()?;
        tenants::create().id(&acme).domain("acme.test").await?;
        let anvil = run(&acme, || Project::factory().create()).await?;

        app.get("http://acme.test/api/projects")
            .await
            .assert_ok()
            .assert_json_count(1);

        assert_eq!(anvil.tenant_id, "acme");

        central(|| app.assert_database_count("projects", 1)).await;

        storage::fake("local")?;
        storage::fake("public")?;

        tenants::delete(&acme).await?;
        Ok(())
    }
}
