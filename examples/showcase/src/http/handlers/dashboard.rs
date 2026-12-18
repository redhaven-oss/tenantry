use laravel::auth::Authenticated;
use laravel::cache;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use redhaven_tenantry::key;
use serde_json::json;

use crate::models::{Project, Task, User};
use crate::usage;

pub async fn show(Authenticated(user): Authenticated<User>) -> laravel::Result<Page> {
    // The usage is in the central database, and the rest in the tenant's. The two reads run at
    // the same time. `laravel::task::spawn` would keep the tenant's database but lose the
    // tenant's ID, which `scope` reads. `redhaven_tenantry::spawn` keeps both.
    let (_, month_start) = usage::this_month()?;
    let usage = redhaven_tenantry::spawn(usage::since(month_start));

    let stats = json!({
        "projects": Project::query().count().await?,
        "openTasks": Task::query().filter(Task::done.eq(false)).count().await?,
        "members": User::query().count().await?,
    });
    let my_tasks = Task::query()
        .filter(Task::assignee_id.eq(user.id) & Task::done.eq(false))
        .with(Task::project)
        .order_by(Task::id)
        .get()
        .await?;

    // With `CACHE_STORE=database`, a tenant's cache is in its own database. In a store that the
    // tenants share, such as Redis, `key` gives each tenant a key of its own:
    // `tenant:acme:<generation>:dashboard.views`.
    let views = cache::increment_or_add(&key(format!("dashboard.views.{}", user.id)), 1, 1.day()).await?;

    // The API runs on the central host too, where `ByApiToken` reads the tenant from the token.
    let api = format!("{}/api/projects", laravel::config().app.url);

    Ok(inertia::render(
        "Dashboard",
        props! { stats, myTasks => my_tasks, views, usage => usage.await??, api },
    ))
}
