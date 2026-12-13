# laravel-tenantry-guard

This crate is internal to [`laravel-tenantry`](https://crates.io/crates/laravel-tenantry). Don't add it to your `Cargo.toml`.

To use Tenantry, add `laravel-tenantry`. It brings this crate with it.

This crate holds the SQL check of `laravel-tenantry`. It stops a statement on a tenant table that doesn't filter on the tenant. Its API changes when `laravel-tenantry` needs a change, so don't build on it.
