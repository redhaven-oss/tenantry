# redhaven-tenant-contract

Which tenant the running work is for: in a tenant, in central, or outside both.

This crate is the agreement between a tenancy package and the packages that hold tenant data. The two never depend on each other. Each depends on this crate alone.

- A tenancy package, such as [`redhaven-tenantry`](https://crates.io/crates/redhaven-tenantry), says which tenant the work is for. It submits a `Tenancy` with `tenancy!`, and runs each piece of work in a scope with `enter`.
- A package that holds rows of tenants reads `current()` before it reads or writes them. It submits each table that holds them with `tenant_table!`, so the tenancy package can delete a tenant's rows.
- A package that runs work in the background for each tenant pages through the tenants with `list`, runs work in a tenant's scope with `run`, and calls `hold` last in each transaction that wrote tenant data. A tenancy package lets it do so with `Tenancy::visits`.

An application calls none of them. It uses the functions of its tenancy package.

## The duties of a tenancy package

- A tenant's ID is text of 1 to 63 characters, never empty. `Id` checks nothing, so the tenancy package keeps the rule, and a package with tenant data may refuse an ID outside it.
- A tenancy package that deletes a tenant deletes that tenant's rows in each table of `tenant_tables()`, before the tenant's ID can be used again. Else a new tenant with the same ID reads the old tenant's rows.

`tenancy()` is `Some` only in a program that uses the tenancy package. So a package checks its rules for tenants in a test only when that test's program uses the tenancy package too.

## One copy in a build

A program has one copy of this crate. Two copies would each hold their own scope: the tenancy package would write one, and the other package would read "outside" from the other, with no error. So the crate is 1.x forever, and has no 2.0. Its `links` key makes Cargo refuse a second copy. A 1.x release only adds to the public API.

The crate was `redhaven-tenant` until its 1.1.0. `redhaven-tenant` 1.2.0 and later re-export this crate, so a program with both names still has one copy. Its `links` value stays `redhaven_tenant`, so Cargo refuses `redhaven-tenant` 1.1.0 or earlier beside this crate. Run `cargo update -p redhaven-tenant` to move such a build to the re-export.

The crate lives in the repository of [Tenantry](https://github.com/redhaven-oss/tenantry), and keeps a version of its own.
