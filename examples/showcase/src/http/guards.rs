use laravel::auth::RequestGuard;
use laravel::container::singleton;
use laravel::prelude::*;
use sha2::{Digest, Sha256};

use crate::models::User;

/// Finds the user of an API token, in the database of the request's tenant. A token of one
/// tenant names no user of another.
#[singleton]
pub struct ApiTokens;

impl ApiTokens {
    /// The hash that the `users` table keeps of `token`.
    pub fn hash(token: &str) -> String {
        hex::encode(Sha256::digest(token))
    }
}

impl RequestGuard for ApiTokens {
    type User = User;

    async fn user(&self, request: &mut Request) -> laravel::Result<Option<User>> {
        let Some(token) = request.bearer_token() else {
            return Ok(None);
        };

        User::first_where(User::api_token.eq(Self::hash(token))).await
    }
}
