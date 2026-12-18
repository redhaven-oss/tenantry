use laravel::Application;
use laravel::foundation::ApplicationBuilder;
use redhaven_tenantry::{Tenant, TenantId, tenants};
use serde_json::json;

/// A fresh application for tests, with the settings below. The tests run on SQLite, or on the
/// database of `DATABASE_URL` in the shell.
pub fn create() -> Application {
    configure().create()
}

pub fn configure() -> ApplicationBuilder {
    let database =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://storage/app/test.sqlite?mode=rwc".to_owned());

    crate::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("DATABASE_URL", database)
        .with_envs([
            ("APP_ENV", "testing"),
            ("APP_DEBUG", "true"),
            ("APP_URL", "http://localhost"),
            ("BCRYPT_ROUNDS", "4"),
            ("BROADCAST_CONNECTION", "discard"),
            ("CACHE_STORE", "database"),
            ("CENTRAL_DOMAINS", "localhost,127.0.0.1"),
            ("DB_CONNECTION", "central"),
            ("FEATURE_STORE", "memory"),
            ("INERTIA_SSR", "false"),
            ("MAIL_MAILER", "log"),
            ("QUEUE_CONNECTION", "sync"),
            ("SESSION_DRIVER", "database"),
            // Test tenants get databases of their own, apart from the development tenants.
            ("TENANT_DATABASE_PREFIX", "test_tenant_"),
            ("WORKFLOW_STORE", "memory"),
        ])
        .refresh_database()
}

/// Creates the test tenant `id`. `acme` and `globex` are subdomains, as `acme.localhost`, and
/// `initech` has the domain `projects.initech.localhost`.
pub async fn tenant(id: &str) -> laravel::Result<Tenant> {
    let (name, domain) = match id {
        "acme" => ("Acme Corporation", "acme"),
        "globex" => ("Globex", "globex"),
        "initech" => ("Initech", "projects.initech.localhost"),
        _ => (id, id),
    };

    tenants::create()
        .id(id.parse::<TenantId>()?)
        .domain(domain)
        .data(json!({ "name": name, "plan": "pro" }))
        .await
}

/// The URL of `path` on the host of the test tenant `id`.
pub fn url(id: &str, path: &str) -> String {
    match id {
        "initech" => format!("http://projects.initech.localhost{path}"),
        _ => format!("http://{id}.localhost{path}"),
    }
}

/// The URL of `path` on the central host.
pub fn central_url(path: &str) -> String {
    format!("http://localhost{path}")
}

/// The tenant ID `text`, such as `acme`.
pub fn id(text: &str) -> TenantId {
    text.parse().expect("a test tenant ID names a database")
}
