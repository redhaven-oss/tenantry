# laravel-tenantry-macros

This crate is internal to [`laravel-tenantry`](https://crates.io/crates/laravel-tenantry). Don't add it to your `Cargo.toml`.

To use Tenantry, add `laravel-tenantry`. It brings this crate with it.

This crate holds the macros of Tenantry: the attributes of tenant models, `#[tenant_model]` and `#[hooks]`, and `tenant_migrations!`. Its API changes when `laravel-tenantry` needs a change, so don't build on it.
