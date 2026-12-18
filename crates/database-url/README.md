# redhaven-tenantry-database-url

This crate is internal to [`redhaven-tenantry`](https://crates.io/crates/redhaven-tenantry). Don't add it to your `Cargo.toml`.

To use Tenantry, add `redhaven-tenantry`. It brings this crate with it.

This crate holds the URL of a tenant's database. It builds that URL from the URL of the application's own database. Its API changes when `redhaven-tenantry` needs a change, so don't build on it.
