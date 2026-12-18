# redhaven-tenantry-guard

This crate is internal to [`redhaven-tenantry`](https://crates.io/crates/redhaven-tenantry). Don't add it to your `Cargo.toml`.

To use Tenantry, add `redhaven-tenantry`. It brings this crate with it.

This crate holds the SQL check of `redhaven-tenantry`. It stops a statement on a tenant table that doesn't filter on the tenant. Its API changes when `redhaven-tenantry` needs a change, so don't build on it.
