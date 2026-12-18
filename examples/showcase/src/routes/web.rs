use laravel::auth::{Authenticate, RedirectIfAuthenticated};
use laravel::http::middleware::Throttle;
use laravel::prelude::*;
use laravel::routing::{Action, resource};
use redhaven_tenantry::{require_central, require_tenant, throttle};

use crate::http::handlers::admin::{companies, invoices as all_invoices};
use crate::http::handlers::{api_token, dashboard, home, impersonation, invoices, projects, roadmap, sessions, tasks};

pub fn routes(route: &mut Router) {
    // Each host has a home page and a login. The `User` model reads the users of the current
    // connection: a tenant's users on its host, and the central staff on the central host.
    route.get("/", home::show);
    route.middleware(RedirectIfAuthenticated).group(|route| {
        route.get("/login", sessions::create);
        route.post("/login", sessions::store);
    });
    route.delete("/logout", sessions::destroy).middleware(Authenticate);

    // The public roadmap of a tenant. On the central host, `by::path()` reads the tenant from
    // the parameter `tenant`. So no other route names a parameter `tenant`.
    route.get("/{tenant}/roadmap", roadmap::show).middleware(require_tenant);

    // A tenant's own host.
    route.middleware(require_tenant).group(|route| {
        route.get("/impersonate/{token}", impersonation::show);

        route.middleware(Authenticate).group(|route| {
            route.get("/dashboard", dashboard::show);
            resource!(projects::{index, create, store, show, update});
            resource!(projects::tasks::{store, update}).shallow();
            resource!(projects::comments::{store});
            resource!(tasks::comments::{store});
            resource!(projects::members::{store});
            // `throttle` counts the uploads of each tenant apart, in a cache store that the
            // tenants share too.
            resource!(projects::attachments::{store, show})
                .middleware_for([Action::Store], throttle("uploads", Throttle::per_minute(20)));
            resource!(projects::digest::{store}).single();
            resource!(projects::export::{store, show}).single();
            resource!(invoices::{index, show});
            resource!(api_token::{store}).single();
        });
    });

    // The central host: the company that runs the tracker.
    route
        .middleware(require_central)
        .middleware(Authenticate)
        .prefix("/admin")
        .group(|route| {
            resource!(companies::{index, create, store, show, update, destroy});
            resource!(companies::domains::{store, destroy});
            resource!(companies::maintenance::{store, destroy}).single();
            resource!(companies::migrations::{store}).single();
            resource!(companies::impersonations::{store});
            resource!(companies::invoices::{store});
            route.get("/invoices", all_invoices::index);
            route.put("/invoices/{invoice}", all_invoices::update);
        });

    route.fallback(async || laravel::abort(404));
}
