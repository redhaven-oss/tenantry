use laravel::foundation::ApplicationBuilder;
use laravel::{Application, inertia, model};
use redhaven_tenantry::{TenantryServiceProvider, by};

use crate::http::middleware::HandleInertiaRequests;
use crate::http::resolvers::ByApiToken;
use crate::models::{Invoice, InvoiceLine, User};
use crate::{routes, seeders};

laravel::db::migrations!(fn migrations = "database/migrations");
redhaven_tenantry::tenant_migrations!(fn tenant_migrations = "database/migrations/tenant");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_migrations(migrations())
        .with_providers(|providers| {
            providers.add(
                TenantryServiceProvider::new()
                    // The resolvers run in this order, and the first that finds a tenant wins.
                    // A tenant's own host: `acme.localhost` is the subdomain `acme` of the central
                    // domain `localhost`, and `projects.initech.localhost` is a domain of its own.
                    .identify(by::domain_or_subdomain())
                    // On the central host: the public roadmap at `/{tenant}/roadmap`.
                    .identify(by::path())
                    // On the central host: the API, whose tokens start with their tenant's ID.
                    .identify(ByApiToken)
                    // On the central host: the roadmap feed, for a server that sends `X-Tenant`,
                    // and for a browser on a tenant's own site, which sends `Origin`.
                    .identify(by::header("X-Tenant"))
                    .identify(by::origin())
                    // Each tenant's projects, tasks, comments, members, and files.
                    .tenant_database(tenant_migrations())
                    .tenant_seeder("demo", seeders::demo)
                    // The tenant tables of the central database. `tenants::delete` deletes the
                    // tenant's rows in the reverse order, so a table comes before the tables
                    // that refer to it.
                    .tenant_model::<Invoice>()
                    .tenant_model::<InvoiceLine>()
                    .tenant_table("usage_events"),
            );
        })
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
        })
        .with_routing(|routing, _| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .channels(routes::channels::routes)
                .health("/up");
        })
        .with_middleware(|middleware, _| {
            middleware.web(|web| {
                web.append(inertia::middleware(HandleInertiaRequests));
            });
        })
}

pub fn create() -> Application {
    configure().create()
}
