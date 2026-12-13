# laravel-tenantry-database-url

This crate is internal to [`laravel-tenantry`](https://crates.io/crates/laravel-tenantry). Don't add it to your `Cargo.toml`.

To use Tenantry, add `laravel-tenantry`. It brings this crate with it.

This crate holds the URL of a tenant's database. It builds that URL from the URL of the application's own database. Its API changes when `laravel-tenantry` needs a change, so don't build on it.
