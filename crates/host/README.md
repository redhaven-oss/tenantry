# laravel-tenantry-host

This crate is internal to [`laravel-tenantry`](https://crates.io/crates/laravel-tenantry). Don't add it to your `Cargo.toml`.

To use Tenantry, add `laravel-tenantry`. It brings this crate with it.

This crate holds the host of a request, and the domains that serve tenants or the application. Its API changes when `laravel-tenantry` needs a change, so don't build on it.
