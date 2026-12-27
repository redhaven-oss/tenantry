use laravel::auth::Auth;
use laravel::hash::Password;
use laravel::inertia::{self, Inertia, Page, props};
use laravel::prelude::*;
use laravel::rate_limit::{self, Limit};
use laravel::validation::ValidRequest;

use crate::http::handlers::admin::companies;
use crate::http::handlers::dashboard;
use crate::models::User;

#[laravel::input]
#[validate(anyone)]
pub struct Login {
    #[transform(lowercase)]
    #[validate(required, email)]
    email: String,
    #[validate(required)]
    password: Password,
    #[serde(default)]
    remember: bool,
}

/// The login of a tenant's users on its host, and of the central staff on the central host.
#[laravel::auth::page(login)]
pub async fn create() -> Page {
    inertia::render("Auth/Login", props! {})
}

pub async fn store(auth: Auth<User>, login: ValidRequest<Login>) -> laravel::Result<Redirect> {
    // A cache store that the tenants share counts each key once for all of them. `key` gives
    // each tenant its own count, so failed logins on one host don't lock out another.
    let key = redhaven_tenantry::key(format!("login:{}|{}", login.email, login.request().ip()));
    let limit = Limit::per_minute(5);

    rate_limit::check(&key, limit).await??;
    if let Err(error) = auth
        .attempt(&login.email, &login.password)
        // The framework's own limit counts an email address once for all tenants, so it never applies.
        .throttle(Limit::per_minute(u32::MAX))
        .remember(login.remember)
        .await
    {
        rate_limit::hit(&key, limit).await?;
        return Err(error);
    }
    rate_limit::clear(&key).await?;

    if redhaven_tenantry::id::<String>().is_ok() {
        Ok(Redirect::intended(dashboard::show, ()))
    } else {
        Ok(Redirect::intended(companies::index, ()))
    }
}

pub async fn destroy(auth: Auth<User>, inertia: Inertia) -> laravel::Result<Redirect> {
    auth.logout().await?;
    inertia.clear_history();

    Ok(redirect!(create))
}
