# redhaven-tenantry-host

This crate is internal to [`redhaven-tenantry`](https://crates.io/crates/redhaven-tenantry). Don't add it to your `Cargo.toml`.

To use Tenantry, add `redhaven-tenantry`. It brings this crate with it.

This crate holds the host of a request, and the domains that serve tenants or the application. Its API changes when `redhaven-tenantry` needs a change, so don't build on it.
