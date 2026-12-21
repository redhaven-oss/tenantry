# redhaven-tenant

The old name of [`redhaven-tenant-contract`](https://crates.io/crates/redhaven-tenant-contract). Depend on that crate in place of this one.

From 1.2.0, this crate re-exports `redhaven-tenant-contract`, and adds nothing. So a program that has both names, such as a package of each, has one copy of the scope. `redhaven-tenant` 1.1.0 and earlier hold a scope of their own, so Cargo refuses one of those beside `redhaven-tenant-contract`. Run `cargo update -p redhaven-tenant` to move such a build to 1.2.0.
