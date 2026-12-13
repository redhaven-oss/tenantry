# Roadmap: one-database mode

This file records the gaps of one-database mode. For each gap, it says what Tenantry does, and what stays the application's job, and why. The gap numbers are from the test application's report, `TENANTRY_GAPS.md`.

In one-database mode, tenant rows share tables and carry a `tenant_id`. The application names those tables with `tenant_model` or `tenant_table`. The application once wrote four things by hand for each tenant model. Now `#[laravel_tenantry::tenant_model]` writes the `creating` hook, and checks the filter of each relationship. `Project::ours()` takes the place of `find`, and a handler takes `Ours<Project>` in place of `Project`. The guard in `src/guard.rs` stops a statement that still forgets its condition, or that names another tenant.

## The framework has no model-wide scopes

Tenantry doesn't wait for a framework change. The framework added model-wide scopes and removed them on the same day, on purpose:

- `cb2912c1` (2026-11-03) added `Hooks::global_scope` and `Builder::without_global_scope`.
- `a187d3ce` (2026-11-03) removed them. Its message says that a scope such as `Document::for_team(&team)`, called in each query that needs it, covers tenancy and keeps the filter visible.
- laravel/rust-framework#570 added them back. It was closed without a merge on 2026-12-08.

So the framework's answer to tenancy is a condition in each query. Tenantry's `scope` is that condition. Three rules follow:

1. Tenantry writes what the application repeats, but the condition stays where the query is built.
2. Tenantry uses the framework's public API. A design that needs a hidden item, such as `__query::<M>()`, says why.
3. The guard stays the backstop for each condition that the application still writes.

## The gaps

| Gap | What the application wrote | Tenantry's part |
| --- | --- | --- |
| GAP-23 | A `creating` hook on each tenant model that sets `tenant_id`. | Closed: `#[laravel_tenantry::tenant_model]` writes the hook. |
| GAP-24 | Each query is built inside `run`, because `scope` reads the tenant when it is called. | Closed for `scope`. The `Unscoped` error names a query built before `run`, and the guard stops a query built in one tenant and run in another. A condition with a bound value stays. |
| GAP-25 | `filter = laravel_tenantry::scope(..)` on each relationship to a tenant table. | Done: the filter is `filter = Project::scope()`, and `#[laravel_tenantry::tenant_model]` checks it when the application compiles. The relationships of other models stay with the guard. |
| GAP-26 | The ID in place of `find`, `fresh`, `refresh`, route model binding, and a tenant model in a job. | Closed for route model binding: a handler takes `Ours<Project>`. `find`, `fresh`, and `refresh` go through `ours()`. A model in a job, `{project:slug}`, and `scope_bindings` stay. |
| GAP-27 | `central(..)` around each database assertion in a test. | Stays. Closed by decision. |

GAP-28 is closed. A `TenantTable` names the tenant column and the key column of one table.

### GAP-23: a hook on each model sets `tenant_id`

Done. The application writes no hook for a tenant model.

- **Before.** Each tenant model had `impl Hooks` with a `creating` function that calls `laravel_tenantry::id()`. The framework stops a model that forgets it. Without `#[model(hooks)]`, `create!` without a `tenant_id` doesn't compile. With `hooks`, and a hook that doesn't set `tenant_id`, the framework fails the create when it runs.
- **Why the application can't share a hook.** A model has one `impl Hooks`, and the application owns it. The framework has no `Creating` event: its model events come after the write.
- **What Tenantry has now.** The crate `crates/macros` gives the attribute `#[laravel_tenantry::tenant_model]`. It goes above `#[model]`:
  - It implements the trait `laravel_tenantry::TenantModel`, which names the tenant column. `column = team_id` names another column.
  - A model without `#[model(hooks)]` gets `hooks`, and an `impl Hooks` whose `creating` sets the tenant column.
  - A model with `#[model(hooks)]` keeps its own `impl Hooks`. The application marks it with `#[laravel_tenantry::hooks]`, which sets the tenant column first in `creating`. Without that mark, the model doesn't compile, and the error names the mark.
  - `TenantryServiceProvider::tenant_model::<Project>()` registers the tenant table from the model: its table, its tenant column, and its key. Without the call, each statement on the model's table fails with `Error::UnnamedTenantModel`, which names the call (GAP-39).
  - `TenantModel` gives `Project::ours()`, the model's query with the current tenant's condition, and `Project::scope()`, the condition alone. `scope()` returns a `TenantScope<Project>`, which `filter` and a relationship's `filter` take.
- **Done when.** `create!(Project { name: "Delta" })` inside `run(2, ..)` saves `tenant_id` 2, and the model has no hook of its own. `tests/model.rs` checks it.

### GAP-24: a query built outside `run` has no tenant

Closed for `scope`. The `Unscoped` error names a query built before `run`, and the guard stops a query built in one tenant and run in another with `OtherTenant`.

- **Before.** `scope` reads the tenant when the application calls it. `run` takes a closure, so the usual query is built inside the tenant. A query built before `run` fails with `Error::Unscoped`. The error didn't name that cause. A query built in one tenant and run in another read the rows of the first tenant, and the guard passed it.
- **Why the ID is in the SQL.** The framework's statement hook gets the SQL of a builder query, but not its bound values. `QueryInfo` shows a value only when the query binds it with `bind_visible`, which the builder doesn't have. So `scope` writes the ID into the SQL, and the guard reads it there.
- **What Tenantry has now.**
  - The `Unscoped` error says that a query built before `run` is one cause, and says to build the query in the closure of `run`. The README's "Queries" says the same.
  - `TenantModel` gives `Project::ours()`, the query of the current tenant. Each call reads the tenant again, so a query made in the closure of `run` is correct. It came with GAP-23.
  - `scope` writes the tenant's ID into the SQL as a text literal, such as `tenant_id = '7'` or `tenant_id = 'acme'`. An ID has only lower case letters, digits, `-`, and `_`, so the literal needs no escape, and no connection. `ours`, `Project::scope()`, the filters of relationships, and `Ours` all go through `scope`.
  - Until 0.5.0, an ID could hold upper case letters. MySQL and MariaDB compare text without case by default, so `ACME` found the tenant `acme`, read its rows, and passed the guard, while it was another tenant on PostgreSQL and SQLite. `TenantId::new` now refuses an upper case letter, on each database.
  - Until 0.4.1, `scope` wrote an ID such as `7` as a number. MySQL and MariaDB compare a number with a text column as a number, so the tenant `7` read the rows of `07`, `7-b`, and `7e0`, and PostgreSQL failed the query. Each database compares a text literal with an integer column as the integer, above 2^53 too.
  - The guard compares each literal on the tenant column with the current tenant's ID as text. A literal of another tenant, or a number, fails with `Error::OtherTenant`, which says to build the query in the closure of `run`.
- **Stays.** A condition with a bound value, such as `Project::tenant_id.eq(id)`, passes the guard whatever tenant it names. The guard can't read the value, for the reason above. `scope` never binds the ID.
- **Stays.** Each tenant's query is a prepared statement of its own. A connection keeps 100 of them by default, so with many tenants it prepares a query again more often. Both are in the limits of the README.
- **Not planned.** A query type of Tenantry's that reads the tenant when it runs. It must copy each method of `Builder` that runs a query, and follow each framework change to them.
- **Done when.** The `Unscoped` error of a query built before `run` says to build it in the closure. A query built in one tenant and run in another fails with `Error::OtherTenant`, for a number ID and a text ID, on each database. `tests/tenant.rs` and `tests/guard.rs` check it. `tests/guard.rs` also checks, on each database, that a statement that the guard passes touches no row of another tenant.

### GAP-25: each relationship names the filter

Done for tenant models. A relationship of a tenant model to another tenant model without its filter doesn't compile.

- **Before.** `#[has_many(filter = laravel_tenantry::scope(Project::tenant_id))]` on each relationship to a tenant table. The guard stopped a relationship without it, when the relationship's query ran.
- **Why the filter stays.** The framework removed model-wide scopes so that a filter shows where the query is built. A relationship's `filter` is that place. So Tenantry checks the filter, and doesn't write it.
- **What Tenantry has now.** The filter is `filter = Project::scope()`, a `TenantScope<Project>`. On a model with `#[laravel_tenantry::tenant_model]`, the attribute checks each relationship:
  - A relationship to a tenant model without `filter = Project::scope()` doesn't compile. The error names the relationship and the filter.
  - A filter of another type doesn't compile either, such as `laravel_tenantry::scope(Project::tenant_id)` or the scope of another tenant model.
  - `Project::scope() & ..` adds a condition, and is still a `TenantScope<Project>`.
  - A relationship to a model that isn't a tenant model needs no filter.
  - The check is in the types. It runs nothing, and writes no filter.
  - It checks `has_one`, `has_many`, `belongs_to`, `belongs_to_many`, `morph_one`, `morph_many`, `morph_to_many`, and `morphed_by_many`. A through relationship reads the related rows through the intermediate model's relationship, which takes the filter. The intermediate model's attribute checks that one.
- **Stays.** A model that isn't a tenant model doesn't carry the attribute. The guard still checks its relationships when they run. It also checks a `morph_to`, whose related models are the variants of an enum, and the join table of a `belongs_to_many`.
- **Done when.** A tenant model with a `#[has_many]` to another tenant model and no filter doesn't compile, and the error names `filter = Project::scope()`. The `compile_fail` examples of `TenantScope` check it, and `tests/model.rs` checks the filtered relationships and the guard.

### GAP-26: the guard stops `find`, route model binding, and models in jobs

Done for route model binding. The application writes `ours()` in place of `find`, `fresh`, and `refresh`. On a route that scopes its bindings, it calls `without_scoped_bindings()` for `Ours`.

- **Before.** `Project::find`, `fresh`, `refresh`, route model binding of a tenant model, and a tenant model stored in a job all read by `id` alone. The guard stops them. The application took the ID and read through `scope`.
- **Why `#[model]` can't do it.** `#[model]` implements `RouteModel`, `FromRequestParts`, and the `find` functions for each model, so neither Tenantry nor the application can change them.
- **What Tenantry has now.** `laravel_tenantry::Ours<Project>`, in `src/binding.rs`. A handler takes it in place of `Project`:
  - It implements the framework's public `RouteModel`, with the parameter and the key of `Project`. Its `FromRequestParts` goes through the framework's `Bound`.
  - It finds the project by its route key, through `Project::ours()`. A project of another tenant is a 404, and so is a key that names no project.
  - In `central`, and outside a tenant, it fails with `Error::NoTenant`.
  - It dereferences to the project. `into_inner` takes the project out.
- **`find`, `fresh`, and `refresh`.** No new API. The application calls `Project::ours().find(id)` and `Project::ours().find_or_fail(id)`. The guard still stops the framework's own functions. The README's "The guard" says so.
- **One find a request.** The framework finds each record of a request once, by its type and the route's parameters. `Ours<Project>` and `Project` are two types. So a `Project` in the same request doesn't get the record of `Ours`, and the guard still stops it. The tenant isn't part of the key: `Request::model` in `run` of another tenant gets the record of the request's tenant.
- **Stays: `{project:slug}`.** It needs the hidden `RouteModel::__find_in_route`. Without it, the framework fails the request with a 500 that names the field.
- **Stays: `scope_bindings`.** It needs the same hidden function. The framework passes the parameters before `{project}` only to that function, so `Ours` can't find the project among the parent's rows. No public item says whether a route scopes its bindings, or which model a parameter names.
  - On `laravel-rust` 0.3.0, `Ours` finds the project among the tenant's rows on such a route.
  - The framework's `0.x` fails that request with a 500 that says to call `without_scoped_bindings()`. Upstream pull request #1103 brought it. Any parameter before `{project}` counts, such as `{tenant}` of `by::path()`.
  - So the route calls `without_scoped_bindings()`, and `Ours` finds the project among the tenant's rows on both. The framework's message names the call, so Tenantry doesn't wrap it.
  - Tenantry can't fail such a route on 0.3.0, because no public item tells it that the route scopes. The README says it now.
  - The route of `routing.channels` scopes its bindings, and the framework writes it. So a channel callback takes the ID through `Params`.
  - To find the project among the parent's rows, a route takes `Project`. The framework finds it through the parent's relationship, whose `filter = Project::scope()` holds the tenant's condition. The parent can't be a tenant model, because the guard stops the read of the parent.
- **Stays: a model in a job.** A worker reads a job's models before any code of the job runs, and it has no tenant then. That needs a hook around a job in the framework. It is the same limit as GAP-13, in the framework limits of the README. The job carries the model's ID.
- **Done when.** A handler that takes `Ours<Project>` returns a 404 for a project of another tenant. Under a parent, in a group that scopes its bindings, a route that calls `without_scoped_bindings()` finds the project of the tenant, and returns a 404 for a project of another tenant, on 0.3.0 and on the framework's `0.x`. `tests/binding.rs` checks it, and `scripts/canary` runs it on `0.x`.

### GAP-27: a database assertion needs `central`

Closed by decision. The application's tests keep `central(..)` around a database assertion on a tenant table.

- **Today.** `app.assert_database_count("projects", 1)` reads the table with no tenant, so the guard stops it. The test wraps it in `central(..)`.
- **Why it stays.** The framework's assertions read the whole table, with no condition. No tenant can make them pass the guard.
- **Decision.** Keep the wrapper. It is one call, and it says that the count spans tenants. The guard's error already names `central`.
- **Pinned.** The guard doesn't skip the framework's assertions, and Tenantry has no assertions of its own. `a_database_assertion_on_a_tenant_table_runs_in_central` in `tests/guard.rs` pins the behaviour: an assertion passes in `central`, and the guard stops it outside `run` and `central`, and in `run`.
