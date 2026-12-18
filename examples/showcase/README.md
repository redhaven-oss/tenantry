# Tenantry showcase

A project tracker on [Laravel for Rust](https://github.com/laravel/rust-framework), with a web UI in Inertia, React, and Tailwind. Each company is a tenant, with its own host and its own database. The central host serves a landing page, the public roadmaps, an API, and the admin of the company that runs the tracker.

It uses each feature of [Tenantry's README](../../README.md) that such an application needs. The [feature map](#feature-map) names the line of each one, and the page, the command, and the test that show it.

The showcase is a package of its own, outside Tenantry's workspace. Tenantry's checks don't build it.

## Start

You need Rust 1.99 and Node 22. SQLite needs no other server.

```sh
cd examples/showcase && scripts/dev-setup.sh && npm run dev
```

`scripts/dev-setup.sh` writes `.env` from `.env.example`, builds the frontend, migrates the central database, and runs `laravel demo:install`. `npm run dev` starts the server, a queue worker, and Vite. Then open <http://localhost:8000>.

| Host | What it serves | Log in as |
| --- | --- | --- |
| `localhost:8000` | The central host: the companies, `/acme/roadmap`, `/api`, and `/admin` | `admin@showcase.test` |
| `acme.localhost:8000` | Acme, the subdomain `acme` | `owner@acme.test` |
| `globex.localhost:8000` | Globex, the subdomain `globex` | `owner@globex.test` |
| `projects.initech.localhost:8000` | Initech, a domain of its own | `owner@initech.test` |

Each password is `password`. Chromium and Firefox send each `*.localhost` host to your own machine, so `/etc/hosts` needs no change. Without such a browser, add the hosts there.

### Other databases and Redis

Set `DATABASE_URL` in `.env` to one of the lines of `.env.example`, then run `scripts/dev-setup.sh`. It starts the server of `compose.yaml` that the URL names, in Docker:

```sh
DATABASE_URL=postgres://postgres:postgres@127.0.0.1:54330/showcase
DATABASE_URL=mysql://root:root@127.0.0.1:54331/showcase
DATABASE_URL=mariadb://root:root@127.0.0.1:54332/showcase
```

With `CACHE_STORE=redis`, the tenants share one cache store, and the script starts Redis too. The app runs without Redis: the cache is then in each tenant's own database.

### Tests

```sh
cargo test                                                                  # SQLite
DATABASE_URL=postgres://postgres:postgres@127.0.0.1:54330/showcase cargo test   # PostgreSQL
SHOWCASE_SHARED_CACHE_STORE=redis cargo test --test cache                   # Redis
```

On MariaDB, the tests need `innodb_snapshot_isolation` off, as `compose.yaml` sets it. `npm run types:check` checks the frontend.

## The application

- **Tenants:** `acme`, `globex`, and `initech`. Each one's database holds its users, projects, tasks, comments, members, and files. A comment belongs to a project or to a task.
- **Tenant tables:** the central database holds the invoices to the tenants, with their lines, and the usage events that the invoices bill. Each row has its tenant's ID. An invoice's key names its tenant, as in `/invoices/acme.01jf3k5f0v8xg1m7c9q2r4t6yw`.
- **The central admin:** list, create, and delete companies, change a plan, add and remove a domain, take a company down for maintenance, migrate it, issue its invoice, and log in as one of its users.
- **Jobs:** the project digest mails each member its open tasks, and the export writes the tasks to a CSV file. Both run on the queue worker, as the tenant.
- **Commands:** `laravel demo:install` and `laravel invoices:issue`, beside Tenantry's `tenants:list`, `tenants:migrate`, `tenants:seed`, `tenants:down`, and `tenants:up`.

## Feature map

Each row names a section of Tenantry's README, the line of the showcase that uses it, and what shows it. The tests are in `tests/`.

| Feature | Where | Shown by | Test |
| --- | --- | --- | --- |
| **Running work as a tenant** | | | |
| `run` | [admin/companies.rs:78](src/http/handlers/admin/companies.rs#L78), [:98](src/http/handlers/admin/companies.rs#L98) | `/admin/companies/acme`: the users and invoices of a tenant | `admin.rs`: `the_admin_shows_a_company_with_its_users` |
| `central` | [console/mod.rs:64](src/console/mod.rs#L64) | `laravel invoices:issue`: the open invoices of all tenants | `commands.rs`: `invoices_issue_bills_each_tenant_once` |
| `id` | [projects/digest.rs:10](src/http/handlers/projects/digest.rs#L10) | The job buttons of a project page | `jobs.rs`: `the_project_page_queues_the_digest` |
| `tenant()` | [handle_inertia_requests.rs:12](src/http/middleware/handle_inertia_requests.rs#L12) | The tenant's name in the header of each tenant page | `identification.rs`: `a_subdomain_serves_its_tenant` |
| `spawn` | [dashboard.rs:16](src/http/handlers/dashboard.rs#L16) | `/dashboard`: the usage of this month | `usage.rs`: `the_dashboard_shows_the_tenants_own_usage` |
| **Finding the tenant of a request** | | | |
| `by::domain_or_subdomain()` | [app.rs:22](src/app.rs#L22) | `acme.localhost`, `projects.initech.localhost` | `identification.rs` |
| `by::path()` | [app.rs:24](src/app.rs#L24), [routes/web.rs:22](src/routes/web.rs#L22) | `localhost:8000/acme/roadmap` | `roadmap.rs`: `the_path_names_the_tenant_on_the_central_host` |
| A resolver of your own | [resolvers.rs:8](src/http/resolvers.rs#L8), [app.rs:26](src/app.rs#L26) | `GET /api/projects` on the central host, with a token from `/dashboard` | `api.rs`: `the_token_names_its_tenant` |
| `by::header(name)` | [app.rs:29](src/app.rs#L29) | `GET /api/roadmap` with `X-Tenant: acme` | `api.rs`: `a_server_names_the_tenant_with_a_header` |
| `by::origin()` | [app.rs:30](src/app.rs#L30) | `GET /api/roadmap` from a page of `acme.localhost` or `projects.initech.localhost` | `roadmap.rs`: `a_subdomain_site_reads_its_roadmap_by_its_origin`, `a_tenant_site_reads_its_roadmap_by_its_origin` |
| `require_tenant`, `require_central` | [routes/web.rs:25](src/routes/web.rs#L25), [:48](src/routes/web.rs#L48) | `/dashboard` on the central host, and `/admin` on a tenant's host: 404 | `identification.rs` |
| `is` | [roadmap.rs:10](src/http/handlers/roadmap.rs#L10) | `acme.localhost:8000/globex/roadmap`: 404 | `roadmap.rs`: `on_a_tenant_host_the_host_wins` |
| **The tenants** | | | |
| `tenants::create()` without `.id`, with `.data` | [admin/companies.rs:61](src/http/handlers/admin/companies.rs#L61) | `/admin/companies/create` | `admin.rs`: `the_admin_creates_a_company_with_its_owner` |
| `tenants::create().id(..)` | [console/mod.rs:39](src/console/mod.rs#L39) | `laravel demo:install` | `commands.rs`: `demo_install_makes_the_demo_tenants` |
| `create` refuses a central or taken domain | [admin/companies.rs:69](src/http/handlers/admin/companies.rs#L69) | `/admin/companies/create` with the domain `localhost` | `admin.rs`: `the_admin_refuses_a_domain_that_serves_no_new_tenant` |
| `tenants::all`, `find`, `find_or_fail` | [home.rs:16](src/http/handlers/home.rs#L16), [console/mod.rs:34](src/console/mod.rs#L34), [admin/companies.rs:93](src/http/handlers/admin/companies.rs#L93) | `localhost:8000`, `/admin/companies` | `identification.rs`: `the_central_host_lists_the_tenants` |
| `Tenant::get` | [billing.rs:33](src/billing.rs#L33) | The plan on `/admin/companies/acme` | `invoices.rs` |
| `tenants::update` | [admin/companies.rs:114](src/http/handlers/admin/companies.rs#L114) | "Change the plan" on `/admin/companies/acme` | `admin.rs`: `the_admin_changes_the_plan` |
| `for_domain`, `add_domain`, `remove_domain` | [admin/companies/domains.rs:17](src/http/handlers/admin/companies/domains.rs#L17), [:22](src/http/handlers/admin/companies/domains.rs#L22), [:32](src/http/handlers/admin/companies/domains.rs#L32) | "Add a domain" on `/admin/companies/acme` | `admin.rs`: `the_admin_adds_and_removes_a_domain` |
| `tenants::delete` | [admin/companies.rs:124](src/http/handlers/admin/companies.rs#L124) | "Delete the company" on `/admin/companies/<id>` | `admin.rs`: `the_admin_deletes_a_company_with_its_rows_and_files` |
| A `TenantCreated` listener | [listeners.rs:9](src/listeners.rs#L9) | The "Getting started" project of a new company | `api.rs`: `the_token_names_its_tenant` |
| `tenants::down`, `tenants::up` | [maintenance.rs:7](src/http/handlers/admin/companies/maintenance.rs#L7), [:16](src/http/handlers/admin/companies/maintenance.rs#L16) | "Take down for maintenance" on `/admin/companies/acme` | `admin.rs`: `a_company_down_for_maintenance_answers_503` |
| **Impersonation** | | | |
| `impersonation::start`, `finish` | [impersonations.rs:21](src/http/handlers/admin/companies/impersonations.rs#L21), [impersonation.rs:10](src/http/handlers/impersonation.rs#L10) | "Log in as" on `/admin/companies/acme` | `admin.rs`: `the_admin_logs_in_as_a_user_of_a_company` |
| **One database** | | | |
| `#[tenant_model]` and `tenant_model::<M>()` | [models/invoice.rs:8](src/models/invoice.rs#L8), [app.rs:37](src/app.rs#L37) | `/invoices` | `invoices.rs`: `an_invoice_gets_its_tenant_and_a_key_of_its_tenant` |
| `tenant_table` | [app.rs:39](src/app.rs#L39) | The usage on `/dashboard` | `usage.rs` |
| `ours` | [invoices.rs:9](src/http/handlers/invoices.rs#L9) | `/invoices` | `invoices.rs`: `a_tenant_lists_only_its_invoices` |
| `scope` | [usage.rs:38](src/usage.rs#L38) | The usage on `/dashboard` | `guard.rs`: `a_query_of_a_tenant_table_without_a_model_needs_scope` |
| A relationship's `filter = M::scope()` | [models/invoice.rs:24](src/models/invoice.rs#L24), [:52](src/models/invoice.rs#L52) | The lines on `/invoices/<key>` | `invoices.rs`: `ours_finds_an_invoice_by_its_key` |
| `#[redhaven_tenantry::hooks]` | [models/invoice.rs:28](src/models/invoice.rs#L28) | The invoice number, such as `acme-2026-12` | `invoices.rs`: `an_invoice_gets_its_tenant_and_a_key_of_its_tenant` |
| The guard | [guard tests](tests/guard.rs#L23) | Each test of `guard.rs` | `guard.rs` |
| `Ours<M>` | [invoices.rs:16](src/http/handlers/invoices.rs#L16) | `/invoices/<key of another tenant>`: 404 | `invoices.rs`: `ours_finds_an_invoice_by_its_key` |
| `TenantKey` | [models/invoice.rs:11](src/models/invoice.rs#L11) | The key in `/invoices/acme.01..` | `guard.rs`: `a_key_of_another_tenant_is_stopped` |
| `TenantKey::check` | [invoices migration:20](database/migrations/2026_12_14_000001_create_invoices_table.rs#L20), [:44](database/migrations/2026_12_14_000001_create_invoices_table.rs#L44) | A line can't name another tenant's invoice | `invoices.rs`: `a_line_cannot_name_another_tenants_invoice` |
| **A database for each tenant** | | | |
| `tenant_migrations!`, `tenant_database` | [app.rs:11](src/app.rs#L11), [:32](src/app.rs#L32) | `database/migrations/tenant` | `projects.rs`: `each_tenant_sees_only_its_own_database` |
| Sessions and the cache in the tenant's database | [tenant migrations](database/migrations/tenant) | Log in on `acme.localhost`, then open `globex.localhost` | `sessions.rs`: `a_session_of_one_tenant_is_a_guest_on_another` |
| `redhaven_tenantry::migrate` | [admin/companies/migrations.rs:7](src/http/handlers/admin/companies/migrations.rs#L7) | "Run its pending migrations" on `/admin/companies/acme` | `admin.rs`: `the_admin_migrates_a_company` |
| **Tenant tables beside tenant databases** | | | |
| `#[model(connection = "central")]` | [models/invoice.rs:9](src/models/invoice.rs#L9), [usage.rs:19](src/usage.rs#L19) | `/invoices` on a tenant's host | `invoices.rs` |
| A foreign key to `tenants.id` | [invoices migration:19](database/migrations/2026_12_14_000001_create_invoices_table.rs#L19) | | `admin.rs`: `the_admin_deletes_a_company_with_its_rows_and_files` |
| **Commands** | | | |
| `tenants:list`, `tenants:migrate`, `tenants:down`, `tenants:up` | Tenantry | `laravel tenants:list` | `commands.rs` |
| `tenant_seeder`, `tenants:seed` | [app.rs:33](src/app.rs#L33), [seeders/mod.rs:7](database/seeders/mod.rs#L7) | `laravel tenants:seed demo --tenants=acme` | `commands.rs`: `tenants_seed_runs_a_tenant_seeder_as_each_tenant` |
| **Cache, Redis, files, and URLs** | | | |
| `key`, for the cache | [dashboard.rs:33](src/http/handlers/dashboard.rs#L33) | The view count on `/dashboard` | `cache.rs` |
| `key`, for a rate limiter | [sessions.rs:33](src/http/handlers/sessions.rs#L33) | Six wrong passwords on `acme.localhost` | `sessions.rs`: `failed_logins_on_one_host_do_not_lock_out_another` |
| `throttle` | [routes/web.rs:38](src/routes/web.rs#L38) | The 21st upload in a minute | `files.rs`: `uploads_are_throttled_for_each_tenant_apart` |
| `path` | [attachments.rs:24](src/http/handlers/projects/attachments.rs#L24), [jobs/export.rs:58](src/jobs/export.rs#L58) | "Upload" and "Export the tasks" on a project page | `files.rs`, `jobs.rs` |
| `Tenant::url` | [home.rs:23](src/http/handlers/home.rs#L23), [jobs/digest.rs:46](src/jobs/digest.rs#L46) | The links on `localhost:8000`, and the digest's links | `jobs.rs`: `the_digest_runs_as_its_tenant_on_a_worker` |
| The mail header with the tenant's URL | [project-digest.html:5](resources/views/mail/project-digest.html#L5) | The digest in the log | `jobs.rs`: `the_digest_runs_as_its_tenant_on_a_worker` |
| **Broadcast channels** | | | |
| An event's channel with the tenant's ID | [events.rs:6](src/events.rs#L6) | Check a task on a project page | `projects.rs`: `a_completed_task_broadcasts_on_its_tenants_channel` |
| `channel` | [jobs/export.rs:38](src/jobs/export.rs#L38), [projects.rs:77](src/http/handlers/projects.rs#L77) | The channel's name on a project page | `jobs.rs`: `the_export_writes_to_the_tenants_directory` |
| A channel with `{tenant}`, checked with `is` | [routes/channels.rs:8](src/routes/channels.rs#L8), [:15](src/routes/channels.rs#L15) | `POST /broadcasting/auth` | `channels.rs` |
| **Queued jobs** | | | |
| `in_tenant` | [jobs/digest.rs:24](src/jobs/digest.rs#L24) | "Mail the digest" on a project page, with the queue worker | `jobs.rs`: `the_digest_runs_as_its_tenant_on_a_worker` |
| `run` in `failed` | [jobs/export.rs:47](src/jobs/export.rs#L47) | The export of a project that was deleted | `jobs.rs`: `a_failed_export_tells_the_tenants_channel` |
| **Testing** | | | |
| A prefix for test databases | [testing.rs:34](src/testing.rs#L34) | | Each test |
| An assertion on a tenant's connection | [tests/projects.rs:200](tests/projects.rs#L200) | | `projects.rs`: `a_database_assertion_names_the_tenants_connection` |
| Fake disks before a `delete` | [tests/admin.rs:195](tests/admin.rs#L195) | | `admin.rs`: `the_admin_deletes_a_company_with_its_rows_and_files` |

## What the showcase leaves out

- `by::domain()` and `by::subdomain()`: `by::domain_or_subdomain()` is both, and the showcase has both kinds of host. Each alone answers the other kind with a 404.
- `by::route(name)`: `by::path()` is `by::route("tenant")`.
- `by::request_data()`, `by::query(name)`, and `by::cookie(name)`: a link or a cookie would choose the tenant of a request to the central host. A cookie of a subdomain can reach the central host.
- `tenant_connection`: each tenant's database is on the central database's server.
- `TenantTable::new(..)` with `column`, `key`, or `tenant_key`: the tenant table `usage_events` has the names that `tenant_table` expects.
- `TenantKey::of`: the showcase creates each row of a tenant table in `run`.
- `TenantTable::join` and `TenantKey::same_tenant`: the showcase has no `belongs_to_many` between two models with tenant keys.
- `id::<i64>()` and integer tenant columns: the IDs are text.
- `TenantUpdated`, `TenantDeleted`, `TenantEntered`, and `TenantLeft`: the showcase has no work at those times.
