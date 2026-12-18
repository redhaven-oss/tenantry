use laravel::auth::Authenticated;
use laravel::inertia;
use laravel::model::update;
use laravel::prelude::*;

use crate::http::guards::ApiTokens;
use crate::models::User;

/// Makes the user a new API token, for the tenant's API. The page shows it once.
pub async fn store(Authenticated(mut user): Authenticated<User>) -> laravel::Result<Redirect> {
    // `ByApiToken` reads the tenant from the token.
    let token = format!("{}.{}", redhaven_tenantry::id::<String>()?, laravel::str::random(40));
    update!(user {
        api_token: Some(ApiTokens::hash(&token))
    })
    .await?;

    inertia::flash("apiToken", token)?;

    Ok(Redirect::back())
}
