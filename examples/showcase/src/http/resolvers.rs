use laravel::prelude::*;
use redhaven_tenantry::{Resolver, Tenant, TenantId, tenants};

/// Finds the tenant of an API token, such as `acme.4f9c..`. The token starts with its tenant's
/// ID, so a client of the API on the central host needs no other header.
pub struct ByApiToken;

impl Resolver for ByApiToken {
    async fn resolve(&self, request: &Request) -> laravel::Result<Option<Tenant>> {
        let Some((tenant, _secret)) = request.bearer_token().and_then(|token| token.split_once('.')) else {
            return Ok(None);
        };

        // Text that is no tenant ID fails `parse` with a 404, and an ID without a tenant fails
        // `find_or_fail` with a 404. `ApiTokens` then checks the token in that tenant's database.
        tenants::find_or_fail(tenant.parse::<TenantId>()?).await.map(Some)
    }
}
