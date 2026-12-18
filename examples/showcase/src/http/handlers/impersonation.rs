use laravel::auth::Auth;
use laravel::prelude::*;
use redhaven_tenantry::impersonation;

use crate::models::User;

/// On the tenant's host: trades the token of the central admin for a login as the tenant's user.
/// A token works once, for 60 seconds, and only on the tenant that it was made for.
pub async fn show(Params(token): Params<String>, auth: Auth<User>) -> laravel::Result<Redirect> {
    let impersonation = impersonation::finish(&token).await?;
    let user = User::find_or_fail(impersonation.user_id.parse::<i64>()?).await?;
    auth.login(&user).await?;

    Ok(Redirect::to(impersonation.redirect))
}
