<img width="1734" height="907" alt="Tenantry Banner" src="https://github.com/user-attachments/assets/10eba7b8-c992-48f4-a950-7a97eb23fc16" />

Multi-tenancy for [Laravel for Rust](https://github.com/laravel/rust-framework).

Tenantry finds the tenant of each request and runs the request as that tenant. A tenant's data can live in the application's database, in a database of its own, or in [both](#tenant-tables-beside-tenant-databases).

- **One database.** Tenant rows share tables and carry a `tenant_id`. A query on a tenant table that doesn't filter on its `tenant_id` fails before it reaches the database.
- **A database for each tenant.** Inside a tenant, the tenant's database is the default connection. Tenantry creates, migrates, and drops the databases.

It needs `laravel-rust` 0.7. Its tests run on PostgreSQL, MySQL, MariaDB, and SQLite.

[`examples/showcase`](examples/showcase) is a project tracker that uses each feature of this README that such an application needs. Its feature map names the line of each one, and its README lists what it leaves out.

## Installation

```toml
[dependencies]
laravel-rust = { version = "0.7", features = ["database-postgres"] }
redhaven-tenantry = "0.17"
```

Your application's `laravel-rust` selects the database driver: `database-postgres`, `database-mysql`, or `database-sqlite`. Tenantry uses that driver. Without one, the framework's database crate doesn't compile, and its errors don't name the cause.

Tenantry 0.17 needs `laravel-rust` 0.7. With another version in your application, Cargo builds both versions of the framework, one without a driver, and the build fails with those errors.

Tenantry brings its own crates with it, such as `redhaven-tenantry-guard` and `redhaven-tenantry-macros`. Don't add them to your `Cargo.toml`.

It brings [`redhaven-tenant-contract`](contract) too, which this repository also holds. That crate is public, while Tenantry's own crates are internal. It is the agreement between a tenancy package, such as Tenantry, and the packages that hold tenant data, so that neither depends on the other. A package with tenant data adds it, and your application doesn't need to. It has three rules. A build has one copy of it, and its `links` key makes Cargo refuse a second. It is 1.x forever, and a release only adds to its public API. It depends on `tokio` and `inventory` alone. It keeps a version of its own. It was `redhaven-tenant` until 1.1.0.

Register the provider in `src/app.rs`, and name each [tenant model](#one-database) of your application, such as `Project`:

```rust
use redhaven_tenantry::{TenantryServiceProvider, by};

Application::configure()
    .with_providers(|providers| {
        providers.add(
            TenantryServiceProvider::new()
                .identify(by::domain())       // find the tenant of each request
                .tenant_model::<Project>(),   // a shared table with a `tenant_id`
        );
    })
```

To give each tenant a database of its own instead, call `tenant_database`, as "[A database for each tenant](#a-database-for-each-tenant)" says. An application can have [both](#tenant-tables-beside-tenant-databases).

With `identify` or `tenant_database`, Tenantry adds the `tenants` and `domains` tables to the application's migrations. Run `laravel migrate` once.

A release of Tenantry can add a migration of these tables. Run `laravel migrate` before you deploy the new version. The `generation` column of the `tenants` table is one, and the `tenant_gates` table is another. The migration of `tenant_gates` gives each tenant its gate, with its generation. Until both are there, each work of a tenant fails before it runs: `run`, each request and job of a tenant, `migrate`, and `tenants:migrate`. `tenants::create` fails too. `tenants::delete` drops the tenant's database and directories, then fails before it removes the tenant's row. The tenant stays down, and a `delete` after `laravel migrate` removes it.

An application that calls only `tenant_model` or `tenant_table` gets no tables, no middleware, and no commands. It names the tenant itself, with `run`.

## Running work as a tenant

`run` takes a tenant ID and a closure, and runs the closure's work as that tenant. `central` runs work that spans tenants, such as an admin report. The innermost `run` or `central` decides.

```rust
use redhaven_tenantry::{TenantId, central, run};

let acme: TenantId = "acme".parse()?;
let projects = run(&acme, || Project::ours().get()).await?;
let total = central(|| Project::query().count()).await?;
```

A tenant ID is a `TenantId`. It has 1 to 63 lower case letters, digits, `-`, or `_`, because it names a database. `parse` checks the text once, and returns `Error::InvalidId` for any other text. An integer is always an ID, so `run(7, ..)` needs no `parse`. Each function that takes an ID takes a `TenantId` or an integer, and `Tenant::id` and the events hold a `TenantId`.

An ID has no upper case letter, on any database. MySQL and MariaDB compare text without case by default, so `ACME` found the tenant `acme` there and read its rows. A tenant's database and its files can ignore case too: MySQL's database names do on Windows and macOS, and so do the file systems there. So no two tenants differ only in case, and a tenant column that compares text without case still reads only its tenant's rows.

Tenantry 0.4 took upper case letters. A row of `tenants` with one now fails each read of it with `Error::InvalidId`, such as `tenants::all()`. Rename the tenant in lower case: its row, its domains, its tenant columns, and its database.

Inside a tenant:

- `redhaven_tenantry::id::<String>()?` returns the tenant's ID. `id::<i64>()?` parses it.
- `redhaven_tenantry::tenant().await?` returns the tenant's row: its `id`, its `data`, and its `domains`.

Outside a tenant, both return an error.

The tenant belongs to the work that you give to `run`, so two requests on one thread stay apart. `laravel::task::spawn` keeps the tenant's database, but loses the tenant's ID. `redhaven_tenantry::spawn` keeps both.

## Finding the tenant of a request

`identify` adds one middleware to the `web` and `api` groups. Call it once for each resolver. The resolvers run in the order of the calls, and the first one that finds a tenant wins.

| Resolver | Reads |
| --- | --- |
| `by::domain()` | The host, such as `acme.example.com`. The `domains` table holds the host. |
| `by::subdomain()` | The first label of a host one level below a central domain, such as `acme`. The `domains` table holds the label. |
| `by::domain_or_subdomain()` | The label for a host below a central domain. The host for any other host. |
| `by::path()` | The route parameter `tenant`, as in `/{tenant}/projects`. |
| `by::route(name)` | The route parameter `name`, in the path or the domain of the route. |
| `by::request_data()` | The header `X-Tenant`, then the query parameter `tenant`, then the cookie `tenant`. |
| `by::header(name)`, `by::query(name)`, `by::cookie(name)` | One of those, with your name. |
| `by::origin()` | The host of the `Origin` header. For a host below a central domain, the label, then the host. The host for any other host. A host without a tenant names no tenant, so a request from another site runs in `central`. |

The host resolvers match a domain. The others read a tenant ID.

- A request that names a tenant that doesn't exist gets a 404. `by::origin()` is the exception: a browser sends `Origin` with a request from any other site, so an `Origin` without a tenant names no tenant.
- An ID with an upper case letter, such as `/ACME/projects`, names no tenant, so it gets a 404.
- A request that names no tenant runs in `central`.
- The central domains serve the application itself. They are the host of `APP_URL`, or the hosts in `CENTRAL_DOMAINS`, with commas between them.
- An entry of `CENTRAL_DOMAINS` is a host, or a host and a port, such as `localhost:8000` or `[::1]:8000`. Tenantry keeps the host only.
- Any other entry stops the boot, such as a URL, a path, or a space. A setting that names no host also stops the boot.

Put `require_tenant` on the routes of the tenants, and `require_central` on the routes of the application itself. Each one answers the other kind of request with a 404.

```rust
use redhaven_tenantry::require_tenant;

route.middleware(require_tenant).group(|route| {
    route.get("/dashboard", dashboard::show);
});
```

For any other way, write a resolver:

```rust
use redhaven_tenantry::{Resolver, Tenant, TenantId, tenants};

struct ByApiKey;

impl Resolver for ByApiKey {
    async fn resolve(&self, request: &Request) -> laravel::Result<Option<Tenant>> {
        let Some((tenant, _secret)) = request.header("x-api-key").and_then(|key| key.split_once('.')) else {
            return Ok(None);
        };

        tenants::find_or_fail(tenant.parse::<TenantId>()?).await.map(Some)
    }
}
```

Text that is no tenant ID, such as `ACME`, fails `parse` with a 404. An ID that names no tenant fails `find_or_fail` with a 404. So this resolver answers both as the resolvers of `by` do.

Things to know:

- The client chooses a header, a query parameter, a cookie, and the `Origin` header. Check that your user belongs to the tenant.
- With a host resolver, the application trusts every host. A host without a tenant gets a 404.
- `by::cookie` reads the cookie before the framework decrypts it. Keep that cookie out of encryption with `EncryptCookies::except`.
- With `by::path`, each handler under `/{tenant}` still receives the `tenant` parameter, and each URL that you build needs it.
- A session stays with the tenant that started it. On another tenant, it starts again empty, so its user is a guest there. When you add Tenantry to a running application, each session that exists is logged out once.

## The tenants

`redhaven_tenantry::tenants` reads and writes the `tenants` and `domains` tables. They are always in the application's own database.

```rust
use redhaven_tenantry::{TenantId, tenants};

let id: TenantId = "acme".parse()?;
let acme = tenants::create()
    .id(&id)
    .domain("acme.example.com")
    .data(json!({ "name": "Acme", "plan": "pro" }))
    .await?;

let name: Option<String> = acme.get("name");

tenants::all().await?;
tenants::find(&id).await?;                       // Option<Tenant>
tenants::find_or_fail(&id).await?;               // a 404 without the tenant
tenants::for_domain("acme.example.com").await?;  // Option<Tenant>

tenants::add_domain(&id, "shop.acme.com").await?;
tenants::remove_domain(&id, "acme.example.com").await?;
tenants::update(&id, |data| data["plan"] = json!("pro")).await?;

tenants::delete(&id).await?;
```

Without `.id`, the tenant gets a new UUID as its ID, and `create` returns it in `Tenant::id`:

```rust
let tenant = tenants::create().domain("acme.example.com").await?;
```

Choose the ID only when you must, such as for the key of a team that your application already has. The examples here use `acme` because it is short. An ID that you choose can be the ID of a tenant that you deleted. The new tenant then gets what stays of the old one in a store that the tenants share and outside [`key`](#cache-redis-files-and-urls), such as its sessions. `key` gives the new tenant keys of its own. No two tenants get the same UUID.

`data` is a JSON column for what your application keeps about a tenant. The framework has one configuration for the application, so keep a tenant's own settings here.

With a tenant database, `create` also creates the database and migrates it. `delete` also drops the database.

`delete` also deletes the tenant's rows from each [tenant table](#one-database), in the transaction that removes the tenant's row. So a new tenant with the same ID reads none of them, and a `delete` that fails keeps each row for the second `delete`. The tables go in the reverse order of the provider's calls, so name a table before the tables that refer to it. A foreign key to `tenants.id` works, with `cascade_on_delete` or without it. On an integer tenant column, an ID such as `07` or `acme` holds no row, so the rows of the tenant `7` stay. A tenant model gives the column's type. For a `tenant_table`, `delete` reads the type from the database. A tenant table that the connection doesn't have holds no rows there, so `delete` skips it. With a database for each tenant, such a table is in the tenant's database, and its rows go with the drop.

The transaction takes its locks in one order. On PostgreSQL, it takes an advisory lock of the tenant's ID first. Then it locks the tenant's gate: its row in the `tenant_gates` table, which `create` writes and nothing changes. Then it deletes the tenant's rows of each tenant table that a package marks as locked first. Then it locks the tenant's row. Then it deletes the tenant's rows of each other tenant table, once, then its domains, then its gate, then its row. A foreign key from `tenant_gates` to `tenants.id` refuses a delete of the tenant's row by hand while the gate is there. Work of the tenant that writes a row with a foreign key to `tenants.id` waits for the lock, and fails after the `delete`. When that work already holds a row that `delete` needs, the two deadlock, and the server ends either one: the work fails, or `delete` runs again and deletes the work's row. A row with a foreign key to another row of the tenant waits and fails too, or makes `delete` run again, and the next run deletes it. Work of the tenant that writes a row without such a key doesn't wait. On MySQL and MariaDB, the delete of a table waits for a row of the tenant that other work wrote and hasn't committed, and deletes it. So such a row stays when the work writes it after the delete of its table. On PostgreSQL, the delete of a table doesn't see a row that commits after the statement starts, so such a row stays when it commits after the delete of its table starts. So give each tenant table a [foreign key](#tenant-tables-beside-tenant-databases) to `tenants.id`, or to a table that has one.

On MySQL and MariaDB, the transaction runs at READ COMMITTED, on a connection of its own to your application's database. At REPEATABLE READ, the default of both, a delete also locks the gap beside each entry of an index that it reads, so an insert of another tenant beside the tenant's rows would wait. The connection has the settings of your application's connection, without its replica. `delete` closes it when the transaction ends. A read after the `delete`, in the same request or command, goes to the writer, as after any write. On PostgreSQL and SQLite, the transaction runs on your application's connection. On PostgreSQL, it runs at READ COMMITTED, so each statement reads the rows that committed before it. At REPEATABLE READ, it would read each table as it was at its first statement, and keep a row that commits after that.

On MySQL and MariaDB, `delete` reads each tenant table through an index whose first part is the whole tenant column: a B-tree or hash index, and not an invisible or ignored one. It names that index in its statement: `PRIMARY` when it is one, else the first by name. So it reads and locks only the tenant's rows. When the statement finds no index of that name, error 1176, because work dropped or hid it after `delete` read the catalogue, `delete` deletes the rows without the index, in the same transaction. Without such an index, the server picks its own plan. For a large tenant, that plan can be a scan of the whole table, and `delete` waits for each row of it that other work holds a lock on. So give each tenant table an index that starts with its tenant column, such as `table.string("tenant_id").index()`. A join table gets the server's plan too.

`delete` joins a transaction of your application's connection that is open in its own task: inside `db::transaction`, or inside the `scope` of a transaction from `begin`. Then it runs as a savepoint of that transaction, at its isolation level. On PostgreSQL, a transaction at another level than READ COMMITTED gets `Error::DeleteNeedsReadCommitted` from `delete`, before `delete` changes anything: the tenant stays up, with each of its rows and files. Start that transaction at READ COMMITTED, or call `delete` outside it. It doesn't join a transaction from `begin` outside its `scope`, or a transaction of another task: it runs apart from it, as other work does, and waits for its locks. In a task that a transaction's task spawned, the framework refuses each statement, so `delete` fails before it changes anything. In the `testing` environment, `delete` runs on your application's connection, which the test holds in its transaction, and joins it. A `delete` that joins a transaction takes the tenant down in that transaction, right after the tables that a package marks as locked first, so a failed `delete` leaves the tenant up. With a database for each tenant, the drop comes before that transaction, so a `delete` that fails after the drop leaves the tenant up without its database. Call `delete` again. With the binary log on and `binlog_format` at `STATEMENT`, MySQL and MariaDB refuse a write at READ COMMITTED. So there the connection of its own keeps the level of the session, REPEATABLE READ by default. In each of these cases, an insert of another tenant beside the tenant's rows can wait for the end of the `delete`.

When its own transaction ends with a deadlock, a serialization failure, MariaDB's error 1020, SQLite's busy error, or a foreign key error, `delete` runs it again from the start. SQLite's busy error comes when another transaction holds the write lock for longer than `busy_timeout`. The update that takes the tenant down runs again after it too. It runs the transaction at most three times in all, and then returns the last error. Work of the tenant that writes during the `delete` causes each of these, and a later run deletes what it wrote. A row that stays causes a foreign key error too, such as a row of another tenant, or of a table that isn't a tenant table, that refers to a row of the tenant. The server's error doesn't say whose row refers, so `delete` runs three times: it deletes the tenant's rows three times, each run rolls back, and then `delete` returns the server's error. A failed run changes no row of your application's connection, except in a table without transactions, such as one of MySQL's `MEMORY` or `MyISAM` engine. A tenant table on another connection loses its rows in each run, in a statement that commits apart. In a transaction that it joins, `delete` runs once, and the error goes to the transaction's owner. In the `testing` environment, `delete` runs once, and returns the error.

A package that keeps rows of tenants in your application's database can name its own tenant tables, through the crate [`redhaven-tenant-contract`](https://crates.io/crates/redhaven-tenant-contract) and its `tenant_table!`. You don't name them. `delete` deletes the tenant's rows of each such table too, in the same transaction, on the application's connection. They go after the rows of your own tenant tables, so your tables can refer to them, and in the order of their names. A package can mark a table as locked first, with `TenantTable::locked_first`, when its work locks the tenant's rows there before any other row of the tenant. `delete` deletes the rows of each such table right after it locks the gate, before it locks the tenant's row, so the two never wait for each other in turn. A table that your provider names too keeps your column, and the package's mark. The guard doesn't check the tables of packages: each package keeps its own rows apart. `delete` deletes the rows of a package's tables on the application's connection only. Rows that a package wrote on another connection stay, and your application deletes them itself. The package reads the current tenant from `redhaven-tenant-contract`. Tenantry sets it there wherever work runs as a tenant or in `central`, and `redhaven_tenantry::spawn` carries it.

Each process records the tenant tables of its release in the central table `tenant_tables` when it boots, and `delete` reads that list, so it deletes the tenant's rows of each table that a release of your application named, such as a table of the release after during a deploy, or after a rollback. A table stays a tenant table while it has its tenant column, so to keep its rows after a release stops naming it, rename or drop that column in a migration. When the list names a table on a connection that the process doesn't have, `delete` returns `Error::UnreachableTenantTable`: delete the tenant from a process that has the connection, or configure the connection there. Until a process has recorded its tables, it refuses each statement that isn't a read with `Error::Unrecorded`, and it tries again each second. The list holds a table's name of up to 255 characters, and a connection's or a column's of up to 64. A process whose release names a longer one refuses to boot with `Error::LongName`.

### Work of packages for each tenant

A package can work for each tenant in the background, such as in a job or a worker of its own, through `redhaven-tenant-contract`. Tenantry fills its functions:

- `redhaven_tenant_contract::list` gives the IDs of the tenants, in order, a page at a time. It reads the application's database, in a tenant's work too. Without the `tenants` table, it returns an error.
- `redhaven_tenant_contract::run` runs work as a tenant, as `run` does, or in `central`. It gives `Gone` for an ID that isn't a `TenantId`, and runs no work. With a database for each tenant, it opens the tenant's database, and gives `Gone` for an ID without a tenant. In one database, it runs the work of an ID without a row, as `run` does. Without the `tenants` table, it runs the work as the ID.
- `redhaven_tenant_contract::connection` gives the name of the tenant's connection, with a database for each tenant. Else it gives none.
- `redhaven_tenant_contract::hold` is the last statement of a transaction that writes for a tenant. It reads the tenant's gate, and gives what the transaction does next. `Yes`: commit. `Later`: a `delete` of the tenant runs, so roll back, and try again later. `Gone`: the tenant was deleted since the work entered it, or deleted and created again, so roll back, and drop the work.

Things to know:

- `hold` never waits for a row lock. Like each statement, it can wait for a lock on the definition of a table, while a change of the schema of `tenant_gates` or `tenants` runs, such as a migration. It needs a transaction: outside one, it returns an error. In `central`, it gives `Yes`. Without the `tenants` table, it gives `Yes` and sends no query.
- With one database for all tenants on PostgreSQL, MySQL, or MariaDB, a `delete` that holds the gate makes `hold` give `Later` at once. A transaction that holds with `Yes` keeps a share of the gate until it ends. A `delete` then waits for it at the gate, and deletes what it committed. So no row of the work stays after the `delete`, in a transaction of your application too.
- There, on PostgreSQL, the `delete`'s advisory lock makes each new `hold` give `Later` while the `delete` waits. So the `delete` waits for the transactions that held before it, and for no new one.
- With a database for each tenant, `hold` reads the gate on the application's database, without a lock: the work writes in another database, which the `delete` drops. On SQLite, one writer runs at a time, so a `delete` and a transaction that writes never run at once.
- With one database for all tenants on MySQL and MariaDB, `hold` needs `innodb_rollback_on_timeout` OFF, its default. With it ON, a lock error would roll back the whole transaction, and `hold` returns an error that says so.
- On PostgreSQL at REPEATABLE READ, and on MariaDB with `innodb_snapshot_isolation`, a transaction that read before a `delete` committed gets the server's error from `hold`: a serialization failure, or error 1020. Roll back, and try again.
- With a database for each tenant, `hold` reads the gate on the application's database. A session of another process can reach the database of a new tenant with the same ID, as "A database for each tenant" says. The work of the old tenant gets `Gone` there, because the new tenant has another generation.
- Code that inserts a `tenants` row by hand, such as a seeder or a fixture, inserts the tenant's gate too: a row of `tenant_gates` with the same `id` and `generation`. `create` writes both. A tenant's row without a gate makes `hold` give `Later`, and Tenantry reports the error "the tenant `acme` has no row in `tenant_gates`; code that inserts a `tenants` row by hand, such as a seeder or a fixture, inserts its gate too: a row of `tenant_gates` with the same `id` and `generation`, as `tenants::create` writes". `delete` returns that error, before it changes anything.

`delete` also deletes the tenant's directory, `tenants/<id>`, from each disk. [`path`](#cache-redis-files-and-urls) puts a tenant's files there.

`delete` takes the tenant down first, so no request writes to a tenant that loses its database. It removes the tenant's row last. When the database can't be dropped, or a disk can't delete the directory, `delete` returns the error and the tenant stays, down, unless the `delete` joined a transaction. So no new tenant gets the ID while the old database or an old file exists. Correct the cause and call `delete` again. When the database couldn't be dropped, nothing is gone yet, and `tenants::up` brings the tenant back. After a disk fails, the database is gone. `tenants:migrate` builds it again, empty, until the second `delete` drops it.

`create` builds the database first, and writes the tenant's rows last. Things to know:

- A `create` that fails, or that ends before its end, keeps no tenant. A `create` without `.id` that fails also drops the database that it made, because no other work can have that UUID. With `.id`, the database can stay, with some of the migrations, and the next `create` of the same ID completes it. A database also stays when the `create` ends before its end, or when the server is away for the drop too. What its listeners did also stays, such as a job that they dispatched.
- No other work sees the tenant before its tables exist. A request, a `delete`, or a `migrate` for it gets "the tenant doesn't exist" until then. Only `run` with the same ID, in the same process, reaches the database during the build.
- The work that builds the tenant runs as the tenant. So a `TenantEntered` listener reads it with `redhaven_tenantry::tenant()`, and can call `migrate` for it. The `tenants` table doesn't have it yet: `tenants::find` returns nothing, `tenants::add_domain` gets "the tenant doesn't exist", and a central row can't refer to it. Do that work in a `TenantCreated` listener.
- One `create` runs at a time in a process, and the others wait. So a second `create` of the same ID gets "the tenant already exists".
- A lock for the tenant's database lets one process migrate it at a time. So when two processes create the same ID at the same moment, the second one waits, runs no migration, and gets "the tenant already exists". Two `tenants:migrate` commands are safe for the same reason. A SQLite database in memory has no such lock, because one process owns it.
- On PostgreSQL, Tenantry 0.1 took its lock inside the tenant's database, and Tenantry 0.3 doesn't take that lock. So to upgrade from Tenantry 0.1, deploy 0.2 to each process before 0.3.

`create` dispatches `TenantCreated`, and `delete` dispatches `TenantDeleted`. `update`, `add_domain`, and `remove_domain` dispatch `TenantUpdated`. `update` gives your closure the tenant's `data` in a transaction that locks the row, so two changes at the same time both stay. Write a listener to give a new tenant its first user or its default data:

```rust
#[listener]
pub async fn add_the_first_user(event: Event<TenantCreated>) -> laravel::Result<()> {
    run(&event.tenant.id, || User::factory().create()).await?;

    Ok(())
}
```

Things to know:

- A central domain can't serve a tenant, so `create` and `add_domain` refuse it.
- A domain is a host name: labels of letters, digits, `-`, and `_`, with a `.` between them. A label has 1 to 63 characters, and a domain has 253 at most.
- `create` and `add_domain` refuse any other text, such as a port, a space, or an empty label. They store the domain in lower case, without the one dot that can end a full name.
- An earlier version stored a domain as it was written. A row with upper case or a dot at its end serves no request. Remove it with `remove_domain`, which also takes the text as the row holds it, and add the domain again. One call removes one row.
- `remove_domain` returns an error when the domain doesn't serve the tenant.
- `remove_domain` can remove a tenant's last domain, because a header or a path can still identify the tenant.
- When a listener fails, the function returns the listener's error. The change stays.

`run` dispatches `TenantEntered` before its work and `TenantLeft` after it. Each event has the tenant's `id`, and its listeners run as the tenant. Things to know:

- Each request of a tenant dispatches both events, so keep the listeners fast.
- A listener that fails is reported, and the work still runs. A listener that panics gives the request a 500, as it does for each event of the framework.
- A `run` inside work that already runs as the same tenant dispatches no event.
- Work can end before its end: it panics, or the client closes the request. `TenantLeft` is still dispatched then, and its listeners run in a task of their own.
- A tenant's migrations run as the tenant, so `tenants::create`, `migrate`, and `tenants:migrate` dispatch both events. A `TenantEntered` listener can then run before the tenant's tables exist.
- A listener can call `migrate` or `tenants::create`. A migration can't: one tenant's migrations run at a time, so that call returns an error.
- Call them in the listener itself, and not in a task that the listener spawns and awaits. During a `create`, such a task waits for the `create`, and the `create` waits for the task.
- The `TenantLeft` listeners of work that ends before its end are background work, so a graceful shutdown waits for them.
- After a shutdown starts, the framework admits no new background work. So when work ends early during a shutdown, its `TenantLeft` listeners can stop at any point, or fail. Don't keep work that must happen in a `TenantLeft` listener.

### Maintenance

`tenants::down` takes one tenant down for maintenance. Each request for that tenant then gets a 503. `tenants::up` brings the tenant back.

```rust
tenants::down(&acme.id).await?;
tenants::up(&acme.id).await?;
```

`run` still works for a tenant that is down. So a job or a command can migrate or repair the tenant in that time. `Tenant::down` holds the state.

## Impersonation

A user of the central application can log in as a user of a tenant, without that user's password. The central application makes a token and sends its user to the tenant. The tenant trades the token for the user to log in.

```rust
use redhaven_tenantry::{TenantId, impersonation, tenants};

/// On the central application: send the admin to the tenant, as the user.
pub async fn store(Params((tenant, user_id)): Params<(String, i64)>) -> laravel::Result<Redirect> {
    let tenant: TenantId = tenant.parse()?;
    let token = impersonation::start(&tenant, user_id, "/dashboard").await?;
    let tenant = tenants::find_or_fail(tenant).await?;

    Ok(Redirect::to(tenant.url(&format!("/impersonate/{token}")).unwrap_or_default()))
}

/// On the tenant: log the user in.
pub async fn show(Params(token): Params<String>, auth: Auth<User>) -> laravel::Result<Redirect> {
    let impersonation = impersonation::finish(&token).await?;
    let user = User::find_or_fail(impersonation.user_id.parse::<i64>()?).await?;
    auth.login(&user).await?;

    Ok(Redirect::to(impersonation.redirect))
}
```

A token works once, for 60 seconds, and only on the tenant that it was made for. Any other use gets a 403. Tenantry doesn't check who may impersonate, so protect the route that calls `start`.

## One database

Give each tenant table a `tenant_id` column. Put `#[redhaven_tenantry::tenant_model]` above the `#[model]` of its model:

```rust
use laravel::model::model;

#[redhaven_tenantry::tenant_model]
#[model]
pub struct Project {
    pub id: i64,
    pub tenant_id: String,
    pub name: String,
}
```

Name the model with `tenant_model`. Its table becomes a tenant table, with the model's tenant column and key. The `tenants` table itself isn't a tenant table.

```rust
use redhaven_tenantry::TenantryServiceProvider;

TenantryServiceProvider::new().tenant_model::<Project>()
```

The guard checks only the tables that the provider names. So each statement on the table of a tenant model that it doesn't name fails with `Error::UnnamedTenantModel`, which names the call, in `central` too. A statement that changes the schema, such as a migration's, still runs.

A model can name its own tenant column with `#[redhaven_tenantry::tenant_model(column = team_id)]`. Its key column is the field that the model marks with `#[key]`.

A tenant column is text or an integer:

| Column | Field | IDs |
| --- | --- | --- |
| Text, such as `table.string("tenant_id")`. A foreign key to `tenants.id` needs one. | `String` | Each ID. |
| An integer, such as `table.big_integer("tenant_id")`. | `i64`, or another integer type | An integer as Rust writes it, in the range of the type: `7` or `-5`, not `07`, `-0`, or `7e0`. |

On an integer column, a tenant model reads no row for any other ID, and its create fails with `Error::MismatchedId`, because `07` would be the row of the tenant `7`. On PostgreSQL, an ID that isn't an integer, such as `acme` or `7e0`, fails the query instead.

A table without a tenant model takes `tenant_table`, with the same names:

```rust
use redhaven_tenantry::{TenantTable, TenantryServiceProvider};

TenantryServiceProvider::new()
    .tenant_table("projects")
    .tenant_table(TenantTable::new("documents").column("team_id").key("uuid"))
```

The rest of this section uses `tenant_id` and `id`. For such a table, read them as the names that it gave.

A migration that changes a tenant table runs outside both `run` and `central`, on each database. The guard passes each statement that changes the schema, there and in `run`: `create table`, `alter table`, `create index`, `drop`, and on PostgreSQL `comment on`, which a `comment` and a `change` send. A `create table .. as select` also reads rows, so the guard checks its `select` as a query: from a tenant table, it runs in `central`. SQLite can't make some changes in place, such as `foreign`, `drop_foreign`, and `change`. For them, the framework copies each row into a new table, `__temp__projects`, drops `projects`, and gives the new table its name. The guard passes that copy outside `run`, because it keeps each column of each row, `tenant_id` too. In `run`, the guard can't tell the copy from a statement that reads the rows of every tenant, so it stops it with `Error::Unscoped`. A tenant migration runs as its tenant, so on SQLite it makes such a change of a tenant table in `central`, as in `central(async || tx.schema().alter(..).await)`. Its `tx` is still the tenant's database there.

The guard can't read some statements that the framework sends for a tenant table, so it stops them with `Error::Unchecked`, in `run` and outside it. Make them in `central`: a table's `comment` in an `alter` on MySQL and MariaDB, and on PostgreSQL the `alter sequence` that a `starting_value` sends, and a `change` of an auto-incrementing `big_integer` column, such as `id`.

### Queries

`Project::ours()` is the model's query, with the condition of the current tenant. It comes from the trait `redhaven_tenantry::TenantModel`, so `use` it:

```rust
use redhaven_tenantry::TenantModel;

let projects = Project::ours().order_by(Project::id).get().await?;
let project = Project::ours().find_or_fail(id).await?;
```

`Project::scope()` is the condition alone, for another query. `redhaven_tenantry::scope(Project::tenant_id)` is the same condition, for a model that isn't a tenant model. It doesn't know the column's type, so on an integer column `07` reads the rows of the tenant `7`. Give such a column only the IDs in the table above.

In `central`, the condition matches every row. Outside both `run` and `central`, it matches no row.

`ours` and `scope` read the tenant when you call them. `run` calls its closure inside the tenant, so build the query in the closure:

```rust
run(&tenant.id, || Project::ours().get()).await?;

// This query was built before `run`, so `ours` saw no tenant, and the query fails.
let query = Project::ours();
run(&tenant.id, || query.get()).await?;

// This query was built in tenant 1, so it names tenant 1, and it fails in tenant 2.
let query = run(1, || async { Ok(Project::ours()) }).await?;
run(2, || query.get()).await?;
```

Outside both `run` and `central`, `ours` and `scope` write `0 = 1`, and in `central` they write `1 = 1`. So a query built before `run`, or built in `central` and run in a tenant, has no `tenant_id` condition, and the guard stops it with `Error::Unscoped`. The error names the `0 = 1` or the `1 = 1`, and says to build the query in the closure of `run`.

`scope` writes the tenant's ID into the SQL as text, as `tenant_id = '7'` or `tenant_id = 'acme'`. Each database compares the text with a text column as text, and with an integer column as the integer. So a query built in one tenant names that tenant. In another tenant, the guard stops it with `Error::OtherTenant`, which says to build the query in the closure of `run`.

### Relationships

A relationship to a tenant model takes the same condition as its `filter`:

```rust
#[has_many(filter = Project::scope())]
pub projects: HasMany<Project>,
```

`&` adds a condition of your own to the tenant's condition:

```rust
#[has_many(filter = Project::scope() & Project::name.ne("Archived"))]
pub active_projects: HasMany<Project>,
```

On a tenant model, `#[redhaven_tenantry::tenant_model]` checks each relationship when the application compiles. A relationship to a tenant model needs `filter = Project::scope()`. Without it, the model doesn't compile, and the error names the relationship and the filter. A filter of another type doesn't compile either, such as `redhaven_tenantry::scope(Project::tenant_id)`. A relationship to a model that isn't a tenant model needs no filter.

The check doesn't write the filter, and it runs nothing. The filter stays in the attribute, where the query is built.

The filter of a `belongs_to_many` keeps the other tenant's models out of a read. Its join table holds the links, and the guard checks it only when the provider names it, as "Tenant keys" says.

It checks `has_one`, `has_many`, `belongs_to`, `belongs_to_many`, `morph_one`, `morph_many`, `morph_to_many`, and `morphed_by_many`. A through relationship reads the tenant model's rows through the intermediate model's relationship. That relationship takes the filter, and the intermediate model's attribute checks it. The guard checks the rest when they run: a `morph_to`, and each relationship of a model that isn't a tenant model.

### New models

`#[redhaven_tenantry::tenant_model]` gives the model a `creating` hook that sets `tenant_id` to the current tenant's ID, so no handler has to. A `tenant_id` in the request's input can't override it. In `central`, and outside a tenant, the create fails with `Error::NoTenant`.

The attribute adds `hooks` to `#[model]`. So `create!` checks the model's other columns when it runs, not when it compiles.

A model with `#[model(hooks)]` keeps its own `impl Hooks`. Mark it with `#[redhaven_tenantry::hooks]`, which sets `tenant_id` first in `creating`. Without the mark, the model doesn't compile.

```rust
#[redhaven_tenantry::tenant_model]
#[model(hooks)]
pub struct Project {
    pub id: i64,
    pub tenant_id: String,
    pub name: String,
    pub locale: String,
}

#[redhaven_tenantry::hooks]
impl Hooks for Project {
    async fn creating(project: &mut Draft<Self>) -> laravel::Result<()> {
        // `tenant_id` is set here.
        let tenant = redhaven_tenantry::tenant().await?;
        project.set(Project::locale, tenant.get("locale").unwrap_or("en".to_owned()));

        Ok(())
    }
}
```

### The guard

`scope` is easy to forget, so Tenantry checks each statement before it reaches the database. A statement on a tenant table must compare `tenant_id` with the current tenant's ID, and an insert must set it. A statement that doesn't fails with a `redhaven_tenantry::Error` that names the table, the cause, and its fix.

The error names the line of your code that built the statement, as the framework gives it. Some framework functions don't pass on that line, such as route model binding. For them, the error says that a framework function sent the statement.

The guard reads only `tenant_id = <the tenant>` joined to the rest of the conditions with `AND`. Under `OR` or `NOT`, the tenant condition can match the rows of other tenants. So `.filter(scope(Project::tenant_id) | Project::name.eq("Alpha"))` fails with `Error::Unscoped`, and its `condition` is `TenantCondition::Loose`. Join `scope` to the other conditions with `&`, or give it a `filter` of its own.

The guard reads the ID in the SQL. A condition of another tenant, such as `tenant_id = '2'` in tenant 1, fails with `Error::OtherTenant`. So does a number, such as `tenant_id = 1`: MySQL and MariaDB compare a number with a text column as a number, so `1` matches `01` and `1-b` too. The SQL doesn't hold a bound value, so the guard passes a condition with one, such as `Project::tenant_id.eq(id)`. Write the condition with `scope`, which the guard can check.

An update can't set `tenant_id`, whatever the value, and neither can the update of an upsert. Such an update can move rows to another tenant, so it fails with `Error::MovesRows`. A model's save writes only the columns that changed. So `update!(project { name: .. })` passes, and so does a form that carries the tenant's own `tenant_id`. To move a row to another tenant, update it in `central`.

An upsert finds the row that it updates by a unique key, not by `tenant_id`, and that row can be another tenant's. So on PostgreSQL and SQLite, the guard passes an upsert only when its `unique_by` holds `tenant_id`, such as `(Project::tenant_id, Project::slug)` for a `slug` field that is unique in each tenant. That needs a unique index on those columns. On SQLite, the index can't hold the `id` of `table.id()`. A row with another tenant's `slug` is then a new row of the tenant. In SQL of your own, the `where` of `do update` can hold the tenant condition instead, as in `where projects.tenant_id = '7'`. On a table with tenant keys, `unique_by` can hold the key in place of `tenant_id`, as "Tenant keys" says.

MySQL and MariaDB update the row of any unique key, whatever `unique_by` names, so there the guard stops each upsert on a tenant table. A replace deletes the row of any unique key, so the guard stops each one on a tenant table: `replace into`, and SQLite's `insert or replace` and `update or replace`. A stopped upsert or replace fails with `Error::Unscoped`, whose `condition` is `TenantCondition::UniqueKey` or `TenantCondition::AnyUniqueKey`. In its place, update the tenant's rows through `ours`, and insert the new ones.

The guard also passes an update or delete of one row by its `id`, because that is how a model saves and deletes itself. Such an update still can't set `tenant_id`. On a table with tenant keys, it passes only a key of the current tenant, as "Tenant keys" says. The guard doesn't check statements in `central`.

The guard reads the names of the tables in the SQL. SQL that runs SQL from a text can build a name that the text doesn't hold, as `'projects_' || 'archive'`, and reach the rows of each tenant. So in `run`, a statement that can run SQL from a text fails with `Error::Unchecked`, whatever its text names, when the provider names a tenant table:

- On PostgreSQL: a `do` block, `prepare`, and `execute`, also in `explain` and `create table .. as`. A function that runs a query from a text, or reads a table by a name in a text: `query_to_xml`, `table_to_xml`, `cursor_to_xml`, `schema_to_xml`, `database_to_xml`, and their `_and_xmlschema` forms, `ts_stat`, `dblink`, `dblink_exec`, `dblink_open`, `dblink_send_query`, `crosstab`, `crosstab2` to `crosstab4`, and `connectby`. And a name in `U&"…"`, whose text spells it with escapes.
- On MySQL and MariaDB: `prepare`, `execute`, and `sys.execute_prepared_stmt`.

The `execute` of a trigger and of a `grant` passes, and so does a `do` of an upsert. A tenant's migrations run as the tenant, so a `do` block there fails too. Run such a statement in `central`, which the guard doesn't check. Outside both `run` and `central`, it passes.

MySQL returns no inserted row, so there the framework reads a new model back by its `id`. The guard passes that read: a read of one row by its `id`, from the place in your code that inserted into the table.

Some framework features read a tenant table by `id` alone, so the guard stops them, unless the table has tenant keys: `Project::find`, `find_or_fail`, `fresh`, `refresh`, a model's `update_values`, route model binding of a tenant model, and a tenant model stored in a job. Each has a way through `ours`:

- In place of `Project::find(id)`, call `Project::ours().find(id)`. `find_or_fail` is the same.
- In place of `fresh` and `refresh`, read the model again: `Project::ours().find(project.id)`.
- In place of `project.update_values(values)`, update the row through `ours`: `Project::ours().filter(Project::id.eq(project.id)).update_values(values)`. It returns the number of rows that it changed, and doesn't reload the model. A model's `update_values` updates its row by its `id`, then reloads the model as `refresh` does. Its update sends the SQL of a model's save, so the guard can't stop it. The guard stops the reload, after the update ran: the call fails with `Error::Unscoped`, the row has the new values, and the model keeps the old ones. The error names the line of the call. Don't call it again for a value that SQL computes, such as `col("views") + 1`, because the value would change twice. A table with tenant keys doesn't have this limit: the guard stops the update by a key of another tenant, before it runs.
- A handler takes `redhaven_tenantry::Ours<Project>` in place of `Project`.
- A job carries the model's ID, and reads the model in `handle`. See "Queued jobs".

`Ours` finds the project by its route key, among the projects of the request's tenant. A project of another tenant is a 404. `Ours` dereferences to the project, and `into_inner` takes it out:

```rust
use redhaven_tenantry::Ours;

// GET /projects/{project}
pub async fn show(project: Ours<Project>) -> Json<Project> {
    Json(project.into_inner())
}
```

In `central`, `Ours` fails with `Error::NoTenant`. So put `require_tenant` on its routes.

`Ours` finds a model by its own parameter alone. A parameter that names a field, as `{project:slug}` does, fails the request. `Ours` doesn't check the parameter before it, so on a route that scopes its bindings, call `without_scoped_bindings`:

```rust
route.scope_bindings().group(|route| {
    // Any project of the tenant, not only the user's.
    route.get("/users/{user}/projects/{project}", projects::show).without_scoped_bindings();
});
```

Without the call, the framework fails the request with a 500: only a `#[model]` supports scoped bindings. Any parameter before `{project}` counts, in the path or the domain, such as the `{tenant}` of `by::path()`. The route of `routing.channels` scopes its bindings too, so a channel callback takes the ID through `Params`, as in "Broadcast channels".

To find the project among the parent's, take `Project` under a parent that isn't a tenant model, as in `/users/{user}/projects/{project:slug}`. The framework finds the project through `User::projects`, and that relationship's `filter = Project::scope()` holds the tenant's condition. Without that filter, or without a parent, the guard stops the read.

### Tenant keys

A tenant key names its tenant, so the guard can check a statement by the key alone. Give a tenant model a key of type `TenantKey`:

```rust
use laravel::model::model;
use redhaven_tenantry::TenantKey;

#[redhaven_tenantry::tenant_model]
#[model]
pub struct Board {
    pub id: TenantKey,
    pub tenant_id: String,
    pub name: String,
}
```

A key is the tenant's ID, a `.`, and a ULID in lower case, as `acme.01jf3k5f0v8xg1m7c9q2r4t6yw`. A create in `run` gives the model a new key of the tenant. A tenant's keys sort by the time that they were made. A `.` needs no escape in a URL, and a tenant's ID can't hold one.

`tenant_model` gives the model's table tenant keys. A table without a tenant model takes `TenantTable::new("boards").tenant_key()`. On such a table:

- A statement by a key of the current tenant passes: a model's `find`, `find_or_fail`, `fresh`, `refresh`, save, `delete`, and `update_values`, and route model binding of the model itself.
- A statement by a key of another tenant fails with `Error::OtherTenant`, before it reaches the database. So a model of another tenant that `Deserialize` made, from a request's input or a job's payload, writes nothing. Its `column` is the key.
- A statement by a bound key fails with `Error::Unscoped`, whose `condition` is `TenantCondition::BoundKey`. `find(&key)` binds the key, and `find(key)` writes its text. Pass the key itself, or start from `ours`.
- An update that sets the key fails with `Error::MovesRows`, as an update that sets `tenant_id` does.
- An insert in `run` must write the key of each row as text, as a create, `insert`, and `upsert` of the model do. A key of another tenant fails with `Error::OtherTenant`, before any row is written, and a bound key fails with `TenantCondition::BoundKey`. An insert without the key fails with `Error::UnscopedInsert`.
- An insert of the rows of a query in `run`, as `insert_using` sends, fails with `Error::Unchecked`. The keys of such rows come from the query, so the SQL doesn't hold them. Run the copy in `central`.
- On PostgreSQL and SQLite, an upsert in `run` whose `unique_by` holds the key passes, as `Board::upsert(rows, [Board::id], [Board::name])`. The key of each row is the tenant's, and the upsert updates only the row with that key. A conflict on another unique key fails the upsert. The row with the key is the tenant's when the table has the check below. MySQL and MariaDB update the row of any unique key, so there the upsert fails with `TenantCondition::AnyUniqueKey`, as on each tenant table.
- A statement with the tenant condition passes, as on each tenant table.

`Ours<Board>` still turns a key of another tenant into a 404. A handler that takes `Board` itself fails the request with `Error::OtherTenant` then.

The key column holds text of up to `TenantKey::MAX_LENGTH` characters, 90: a tenant's ID of 63 characters, the `.`, and 26 characters. Give the table a check that each key starts with its row's tenant:

```rust
tx.schema()
    .create("boards", |table| {
        table.string("id").length(TenantKey::MAX_LENGTH).primary();
        table.string("tenant_id").length(63);
        table.string("name");
        table.check("boards_tenant_key", TenantKey::check("id", "tenant_id"));
    })
    .await
```

The check is the same SQL on each database, `substr(id, 1, length(concat(tenant_id, ''))) = concat(tenant_id, '') and substr(id, length(concat(tenant_id, '')) + 1, 1) = '.'`. So the database refuses a row whose key names another tenant, in `central` and in SQL of your own too. `concat` gives the tenant column as text, so the tenant column can be text or an integer. MySQL names checks across the whole database, so give each table's check a name of its own.

The guard checks the key of each row that an insert in `run` writes, so there a key of another tenant writes nothing, even without the check. The check refuses the rows that the guard doesn't check:

- A row that `central` writes, or that work outside both `run` and `central` writes, such as a seeder.
- A row whose `tenant_id` names another tenant than its key. The guard reads a row's key, and not its `tenant_id`. `insert` and `upsert` run no hooks, so their rows hold the `tenant_id` that you give them.
- A row that SQL outside the framework writes.

A statement by a key, and an upsert by a key, reach the row with that key. Without the check, that row can be another tenant's.

`FromStr`, `TryFrom`, `Deserialize`, and the read of a row check a key's text. Text that isn't a tenant's ID, a `.`, and 26 lower case letters and digits fails with `Error::InvalidKey`. A route parameter that isn't a key is a 404. So a key holds no quote, space, or `;`, and its text is safe in SQL.

In `central`, a create fails with `Error::NoTenant`, as on each tenant model. To insert a row there, as a seeder does, give it a key with `TenantKey::of(&tenant.id)`.

A relationship writes the key as text too: `belongs_to`, `has_many`, their eager loads, `with_count`, and `has`. It still takes `filter = Board::scope()`.

A foreign key that holds a tenant key needs a check of its own. An insert or an update binds the foreign key, so the guard can't read its tenant. Without the check, a card of `acme` can name a board of `globex`, as in `create!(Card { board: &globex_board, .. })` in `acme`. Then `globex` counts no such card, and the delete of `globex` deletes it through a cascade. The same check refuses such a row:

```rust
table.check("cards_board_tenant_key", TenantKey::check("board_id", "tenant_id"));
```

A `belongs_to_many` between two models with tenant keys keeps its links in a join table. The join table has a tenant key of each model, and no tenant column. Name it with `TenantTable::join`, after its models:

```rust
use redhaven_tenantry::{TenantTable, TenantryServiceProvider};

TenantryServiceProvider::new()
    .tenant_model::<Label>()
    .tenant_model::<Ticket>()
    .tenant_table(TenantTable::join("label_ticket", ["label_id", "ticket_id"]))
```

Then, in `run`:

- The relationship's work passes: its query, `attach`, `sync`, `toggle`, and `detach` of the tenant's models, and its eager load, `with_count`, and `has`. Each compares a key of the join table with a key of the tenant, or joins the join table to the key of a tenant table.
- An `attach`, `sync`, or `toggle` of a model of another tenant fails with `Error::OtherTenant`, before any link is written. So does a statement that compares a key with a key of another tenant. Its `column` is the key.
- A statement without such a key fails with `Error::Unscoped`, whose `condition` is `TenantCondition::MissingKey`, such as raw SQL that reads each link. A bound key fails with `TenantCondition::BoundKey`.
- An insert writes each key as a key of the tenant, as `attach` does. An insert without one of the keys fails with `Error::UnscopedInsert`. An update that sets a key fails with `Error::MovesRows`.

Give the join table a check that its keys name the same tenant, so the database refuses a link of two tenants, in `central` and in SQL of your own too:

```rust
table.check("label_ticket_tenant_key", TenantKey::same_tenant("label_id", "ticket_id"));
```

The check is the same SQL on each database, `substr(label_id, 1, length(label_id) - 26) = substr(ticket_id, 1, length(ticket_id) - 26)`. A key ends with 26 characters, so the rest of it is its tenant and the `.`.

`tenants::delete` deletes each link with a key of the tenant. It deletes the links before the rows of the models, when the provider names the join table after them, so the join table's foreign keys need no cascade.

The provider doesn't find a join table by itself. Without `TenantTable::join`, the guard doesn't check the join table, and each tenant reads and writes each link, as `label.tickets().attach(globex_ticket.id)` in `acme`.

To move a table that has rows to tenant keys, make a migration in `central` that does these steps:

1. Copy the rows aside.
2. Give each row a key with `TenantKey::of` of its `tenant_id`.
3. Give each foreign key the new key of the row that it names.
4. Make the table again with the key column, its checks, and its foreign keys.
5. Copy the rows back, then drop the copy.

The copy reads the rows of every tenant, so the guard stops it outside `central`: a `create table .. as select` from a tenant table fails with `Error::Outside`. On MySQL and MariaDB, each schema statement commits, so keep the copy until the rows are back. A key that `TenantKey::of` makes sorts by the time of the move, not by the time of its row. So sort such a table by a column such as `created_at`.

Limits of tenant keys:

- Each key is a statement of its own, as each tenant's ID is with `scope`. 300 reads by 300 keys of one tenant, against 300 reads through `Board::ours().find(&key)`, which binds the key, on one machine with the databases in Docker:

  | Database | Prepared, by keys | Prepared, through `ours` | Time, by keys | Time, through `ours` |
  | --- | --- | --- | --- | --- |
  | PostgreSQL 17 | The connection's 100 statements fill, and each new key prepares again | None more | 209 to 237 ms | 158 to 193 ms |
  | MySQL 8.4 | 301 | 1 | 170 to 314 ms | 121 to 159 ms |
  | MariaDB 11.7 | 301 | 1 | 176 to 213 ms | 111 to 144 ms |
  | SQLite | No server to prepare on | No server to prepare on | 61 to 65 ms | 60 to 66 ms |

  A database across a network adds a round trip for each prepare. A raised `statement_cache_capacity` doesn't help keys that are new. For a hot read, bind the key through `ours`.
- The guard reads one key, not a list. A read by a list of keys needs the tenant condition: `Board::query().find_many(keys)` fails with `Error::Unscoped`, and `Board::ours().find_many(keys)` passes.
- A nullable key, `Option<TenantKey>`, doesn't compile. The framework writes an `Option` as a bound value, and a `TenantKey` writes its text.
- A key is up to 90 characters long, in the table and in each index that holds it.

## A database for each tenant

`tenant_database` takes the migrations that build a tenant's database. Keep them in a folder of their own, apart from the application's migrations. Make the folder first, because the application doesn't compile without it:

```sh
mkdir -p database/migrations/tenant
```

Git keeps no empty folder, so add a tenant migration before you commit. Then name the folder:

```rust
redhaven_tenantry::tenant_migrations!(fn tenant_migrations = "database/migrations/tenant");

TenantryServiceProvider::new().tenant_database(tenant_migrations())
```

`tenant_migrations!` takes what the framework's `laravel::db::migrations!` takes, and goes at module level too. A tenant migration is a migration file of the framework, with the same `migrate` function:

- `pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()>` runs in a transaction.
- `pub async fn migrate(connection: &Connection) -> laravel::Result<()>` runs without one.
- A file whose `migrate` comes from a macro call, such as `laravel::cache::tables!();`, runs in a transaction.

`laravel tenants:make-migration create_notes_table` writes a new tenant migration in the folder.

A change to a tenant migration builds the application again. A new or a removed tenant migration does so when your `build.rs` prints `cargo::rerun-if-changed=database/migrations`. A new application has that line, and it covers `database/migrations/tenant`.

Tenantry runs the tenant migrations with a migrator of its own. It records them in the `migrations` table of the tenant's database, with the rows that the framework's `migrate` command writes in the application's database.

Inside a tenant, the default connection is the tenant's database, so `Note::query()` needs no condition. Inside `central`, it is the application's own database.

A tenant uses the application's own connection, with the database `tenant_` and its ID, such as `tenant_acme`. `TENANT_DATABASE_PREFIX` replaces `tenant_`. The application's connection must be a URL, as `DATABASE_URL` is. With SQLite, a tenant gets the file `tenant_acme.sqlite` beside the application's file. `delete` drops the tables and keeps the file, because another process can hold a connection to it.

The name of the database must fit the server: 63 bytes on PostgreSQL, and 64 characters on MySQL and MariaDB. So with the prefix `tenant_`, an ID has 56 characters at most on PostgreSQL. `create` returns an error for a longer name, and keeps no tenant.

For a database on another server, or with its own credentials, give the connection yourself:

```rust
TenantryServiceProvider::new()
    .tenant_database(tenant_migrations())
    .tenant_connection(|tenant| {
        let host: String = tenant.get("database_host").unwrap_or("db".to_owned());
        ConnectionConfig::new(format!("postgres://app@{host}/tenant_{}", tenant.id))
    })
```

Things to know:

- An unused connection to a tenant's database closes 60 to 120 seconds after its last use. A connection from `tenant_connection` keeps its own `idle_timeout`.
- The queue's jobs, its failed jobs, its batches, and the workflow runs stay in the application's database. Set `DB_QUEUE_CONNECTION` and its siblings only for another choice.
- Tenantry reads the default connection before your `with_config` runs. If you change the default connection there, also name the queue's connection there.
- Sessions, the database cache, and the feature flags follow the default connection, so each tenant keeps its own. Their tables belong in the tenant migrations and in the application's migrations.
- Only a tenant in the `tenants` table gets a connection. `run` with any other ID opens no connection, and each query of its work on the default connection fails. `redhaven_tenantry::migrate` is the exception: it builds the database of the ID that you give it.
- One process opens as many connections to a tenant's database as to the application's own. `TENANT_DATABASE_MAX_CONNECTIONS` gives another number, 1 or more. It doesn't change a connection from `tenant_connection`.
- A process keeps a tenant's connection until it ends. After you change what `tenant_connection` reads, restart each server. When one process deletes a tenant, the other processes keep the connection, and its queries fail. After a `create` of the same ID, they reach the new tenant's database. See the limits.
- Work that started as a tenant before the tenant's `delete` still runs, such as a job. In the process that deleted the tenant, each statement of that work on the tenant's database fails with `Error::Deleted` once the tenant's row is gone, in a `run` inside the work too. So the work writes nothing in the database of a new tenant with the same ID. Its statements on the application's database still run. The process keeps the ID and the generation of each tenant that it deletes until it ends. `delete` drops the database before it removes the tenant's rows, and closes the connections of its process to the database before it returns.
- The tenants' databases share the application's account, and the account opens each of them. So on MySQL and MariaDB, raw SQL on a tenant's connection reaches the other tenants' databases by their names, as in `select body from tenant_globex.notes`. A `tenant_connection` with an account for each tenant, with rights on its own database alone, closes that. On SQLite, a connection reaches another file only through `attach`, which fails, as the next point says. On PostgreSQL, a query can't name another database.
- A statement that moves a tenant's connection to another database fails with `Error::MovesConnection`: `use` on MySQL and MariaDB, and `attach` on SQLite. The pool keeps the connection, so the tenant's later queries on it would reach the other database. Such a statement fails in `central` too. A `use` or an `attach` on the application's connection passes, and so does a `detach`. Open a connection of its own to another database, with `db::manager().connect`. On MariaDB, a `use` that `prepare` or `execute immediate` builds from text still runs: an account for each tenant closes that too.
- A model of a tenant's database belongs to the `run` that read it. It keeps the connection that read it, so its save, its delete, and the queries of its relationships go to that tenant's database. In the `run` of another tenant, each of those statements fails with `Error::OtherTenantDatabase`. Read the model again in that `run`, or work on it in a `run` of its own tenant, which can be inside the other `run`. In `central`, and outside both, its statements still go to its tenant's database.
- Tenantry knows a tenant's connection by its name: `tenant_` and the ID, such as `tenant_acme`. `TENANT_DATABASE_PREFIX` doesn't change it. So give no other connection such a name.

## Tenant tables beside tenant databases

An application can have both: a database for each tenant, and tenant tables in its own database, such as the support tickets that the tenants send to the company that runs it.

Inside `run`, the tenant's database is the default connection. So a tenant model names the application's connection in its `#[model]`. That is the connection that `DB_CONNECTION` names, `postgres` in a new application:

```rust
use laravel::model::model;

#[redhaven_tenantry::tenant_model]
#[model(connection = "postgres")]
pub struct Ticket {
    pub id: i64,
    pub tenant_id: String,
    pub subject: String,
}

TenantryServiceProvider::new()
    .tenant_database(tenant_migrations())
    .tenant_model::<Ticket>()
```

Without the connection, each query of the model inside `run` goes to the tenant's database, which has no `tickets` table. It fails with the database's error, such as `relation "tickets" does not exist (Connection: tenant_acme, ...)`. A query of a table without a tenant model names the connection too, as in `db::connection("postgres")?.table("replies")`. In `central`, the default connection is the application's own, so a query there needs no name.

The tables are in the application's database, so their migrations go in the application's migrations, not in the tenant migrations.

The guard knows a tenant table by its name alone, on each connection. So give each table of the tenant migrations a name that no tenant table has. A table of a tenant's database with a tenant table's name is checked as the tenant table: a query of it without `tenant_id` fails with `Error::Unscoped`. With the name of the table of a tenant model that the provider doesn't name, each statement on it fails with `Error::UnnamedTenantModel`. The guard can't go by the connection instead. On MySQL and MariaDB, a tenant's connection reaches the application's database by its name, as in `portal.replies`. And a `tenant_connection` can give a tenant the application's own database.

`delete` drops the tenant's database, and deletes the tenant's rows of the tenant tables in the application's database. Work as a deleted tenant, such as a job that was queued before the `delete`, still reaches the application's database. So a tenant model there can write a row after the `delete`. A foreign key from the tenant column to `tenants.id` refuses such a row:

```rust
table.string("tenant_id").index();
table.foreign(["tenant_id"]).references("tenants", ["id"]);
```

`tenants.id` is text, so the key needs a [text tenant column](#one-database). PostgreSQL, MySQL, and MariaDB refuse a key from an integer column. SQLite takes it.

## Commands

```sh
laravel tenants:list
laravel tenants:migrate                # every tenant
laravel tenants:migrate acme globex
laravel tenants:make-migration create_notes_table
laravel tenants:seed                   # the first tenant seeder, as every tenant
laravel tenants:seed demo --tenants=acme,globex
laravel tenants:down acme              # each request for the tenant gets a 503
laravel tenants:up acme
```

`tenants:migrate` runs the pending tenant migrations. Run it after you add a tenant migration. It also creates a database that is missing. `redhaven_tenantry::migrate(id).await?` does the same for one tenant from your code. It returns an error for an ID that names no tenant.

`tenants:make-migration` writes a new tenant migration in the folder of `tenant_migrations!`. It takes what the framework's `make:migration` takes, and writes the same file:

- A name, such as `create_notes_table`. A name of that form gives the migration a table to create, and a name such as `add_slug_to_notes_table` a table to change.
- `--create=notes` names the table to create, and `--table=notes` the table to change.

The folder is under the base path of the application, as for `make:migration`. Tenant migrations that `tenant_migrations!` didn't make name no folder, so the command fails for them.

The command creates no folder, so it fails for a folder that the application doesn't have. `add` keeps the folder of the set that it adds to, and a set of a package names the package's folder. So start with the application's own set:

```rust
let mut migrations = tenant_migrations();
migrations.add(package_migrations());
TenantryServiceProvider::new().tenant_database(migrations)
```

The command writes the whole file under a hidden name, then gives it its name. So a write that stops halfway leaves no migration that breaks the build.

`tenants:seed` runs a tenant seeder as each tenant. Give the provider each tenant seeder, with its name:

```rust
use laravel::db::seeder;

#[seeder]
pub async fn database() -> laravel::Result<()> {
    roles().await
}

#[seeder]
pub async fn roles() -> laravel::Result<()> {
    // ...
    Ok(())
}

TenantryServiceProvider::new()
    .tenant_seeder("database", database)
    .tenant_seeder("roles", roles)
```

`tenants:seed roles` runs `roles`. Without a name, `tenants:seed` runs the seeder of the first `tenant_seeder` call, which is `database` here. A name that no tenant seeder has fails the command, and the error lists the names. The seeders of `db:seed` aren't tenant seeders until you give them to the provider.

A tenant seeder is an async function without parameters that returns `laravel::Result<()>`. It needs no `#[seeder]`. Each tenant gets one transaction, so a seeder that fails leaves no row in that tenant.

`db:seed` runs a seeder once, however many seeders call it. `tenants:seed` runs it once for each call. So when `database` calls `roles` and `users`, and `users` calls `roles` too, `roles` runs twice in each tenant.

A tenant that fails doesn't stop the others. The command then names the tenants that failed, and exits with 1. In production, `tenants:seed` asks first, unless you pass `--force`.

Without an ID, `tenants:down` and `tenants:up` change every tenant.

## Cache, Redis, files, and URLs

The framework's cache, Redis connections, disks, and URL builder don't know about tenants. These helpers keep a tenant's values apart. Outside a tenant, `key` and `path` return their argument.

```rust
use redhaven_tenantry::{key, path, tenant};

cache::put(&key("greeting"), "hello", 10.minutes()).await?;   // "tenant:acme:01jf3k5f0v8xg1m7c9q2r4t6yw:greeting"
redis::incr(key("visits"), 1).await?;                         // "tenant:acme:01jf3k5f0v8xg1m7c9q2r4t6yw:visits"
photo.store(path("photos")).await?;                           // "tenants/acme/photos"

// In a job or a command, `route!` builds from `APP_URL`, which no tenant serves.
let link = route!(invoices::show, invoice.id)?;
let link = tenant().await?.url(&link);                        // Some("https://acme.example.com/invoices/5")
```

`Tenant::url` puts a path, or a URL of the application, on the tenant's first domain. It keeps the scheme and the port of `APP_URL`. It returns `None` for a tenant without a domain.

A key holds the tenant's ID and its generation: a ULID that `tenants::create` writes in the tenant's row and in its gate, its row in `tenant_gates`. `run` reads it from the gate. `run` reads the generation once in each request, job, or command, so `key` sends no query. A `run` inside a `run` of the same tenant reads nothing. Work keeps the generation that it read, so work of the old tenant that runs on after the delete keeps the old keys. Each gate has a generation: `laravel migrate` gives a new one to each tenant that an earlier version created without one. Work as an ID that the `tenants` table doesn't have gets keys without a generation, as `tenant:acme:greeting`. A `run` that can't read the generation returns the error, and its work doesn't run, so a lock or a rate limiter never gets another key of the same tenant.

`tenants::delete` deletes the directory that `path` uses, so keep each file of a tenant under `path`. It can't remove a tenant's `key` values from a shared store, because the framework's cache has no removal by prefix. Those values stay until they expire, or until the store is flushed. A new tenant with the same ID gets another generation, so it reads none of them. To remove them sooner, keep the tenants' values in a cache store of their own, such as one named `tenants`, and flush it with `laravel cache:clear tenants`. A flush removes the values of each tenant in the store, so give the store only values that can be lost. A key that your code builds without `key` stays where the new tenant reads it.

Use `key` for each value in a store that the tenants share: a cache entry, a Redis key, a lock, or a rate limiter's key. The cache and the sessions in a tenant's own database need no `key`.

The framework's `Throttle` middleware counts a client by user ID or by IP address only. In a shared store, the user `1` of two tenants then shares one count. `redhaven_tenantry::throttle` counts each tenant apart:

```rust
route
    .post("/uploads", uploads::store)
    .middleware(redhaven_tenantry::throttle("uploads", Throttle::per_minute(60)));
```

A throttle in the global middleware runs before identification, so it can't count each tenant apart.

The framework's `attempt` and `validate` count failed logins by email address and client network only. In a shared store, five wrong passwords on one tenant's host then lock the same address out of the others. Give `attempt` the limit `.throttle(Limit::per_minute(u32::MAX))`, and count the logins with `rate_limit` and a `key` of your own. [`sessions.rs`](examples/showcase/src/http/handlers/sessions.rs) of the showcase does this.

A mail view of the framework links its header to `APP_URL`, which no tenant serves. Give the view the tenant's URL, and replace the `header` block:

```html
{% block header %}{{ mail.header(app_name, home, logo=mail_logo) }}{% endblock %}
```

Here `home` is a field of the mailable that holds `tenant().await?.url("")`.

## Broadcast channels

One broadcast server carries the channels of every tenant. A channel named `orders.5` is the same channel for each tenant. So put the tenant in the name of each channel of a tenant.

An event names its channels from its fields. Give it the tenant's ID:

```rust
#[derive(Event)]
#[event(broadcast(private = "tenants.{tenant_id}.orders.{order_id}"))]
pub struct OrderShipped {
    pub tenant_id: String,
    pub order_id: i64,
}

OrderShipped { tenant_id: redhaven_tenantry::id()?, order_id }.dispatch().await?;
```

`channel` builds the same name for a one-off broadcast, or for the browser:

```rust
use redhaven_tenantry::channel;

broadcast::private(channel(format!("exports.{export_id}")))   // "tenants.acme.exports.9"
    .send("export.progress", json!({ "percent": 75 }))
    .await?;
```

Register the channel with a `{tenant}` parameter, and check it with `is` in the callback:

```rust
pub fn routes(channel: &mut Channels) {
    channel.private("tenants.{tenant}.orders.{order}", order);
}

async fn order(Params((tenant, order)): Params<(String, i64)>, user: Authenticated<User>) -> laravel::Result<bool> {
    Ok(redhaven_tenantry::is(&tenant) && Order::query().filter(Order::id.eq(order) & Order::user_id.eq(user.id)).exists().await?)
}
```

`is` tells whether the request runs as that tenant. Without the check, a user of one tenant can subscribe to another tenant's channel when the IDs match. The authorization request is in the `web` group, so Tenantry identifies its tenant as it does for any request.

## Queued jobs

A job doesn't get the tenant of the code that dispatches it. Give the job the tenant's ID, and name the `in_tenant` middleware. `handle` then runs as the tenant:

```rust
#[derive(Queueable)]
pub struct ArchiveProjects {
    pub tenant_id: redhaven_tenantry::TenantId,
}

#[job]
impl ArchiveProjects {
    fn middleware(&self) -> impl IntoMiddleware {
        redhaven_tenantry::in_tenant(self.tenant_id.clone())
    }

    async fn handle(self) -> laravel::Result<()> {
        Project::ours().update().name("Archived").await?;

        Ok(())
    }
}

ArchiveProjects { tenant_id: redhaven_tenantry::id()? }.dispatch().await?;
```

Things to know:

- A job that runs inline, as the `sync` queue connection does in tests, does inherit the dispatcher's tenant. A job on a worker doesn't. Without the middleware, such a job passes your tests and fails on the worker.
- With a database for each tenant, a job that runs inline starts on the application's database, in the dispatcher's tenant. Each of its statements on the default connection fails with `Error::LostTenantDatabase`. With the middleware, the job runs in the tenant's database.
- The worker reads a model in a field of the job before the middleware runs. Carry the ID of a tenant's model, and read the model in `handle`.
- The `failed` function of a job runs with no tenant. Call `redhaven_tenantry::run` there.

Tenantry doesn't carry the tenant for you. The framework copies the context values of a request into each job, but one request has one set of values. Two tenants that run at the same time in one request, such as with `join!`, would share it, and a job could get the wrong tenant.

## Testing

Create a tenant, create its data inside `run`, and send requests to its domain:

```rust
let acme: TenantId = "acme".parse()?;
tenants::create().id(&acme).domain("acme.test").await?;
let anvil = run(&acme, || Project::factory().create()).await?;

app.get("http://acme.test/api/projects")
    .await
    .assert_ok()
    .assert_json_count(1);
```

With a tenant database, each running test gets its own copy of a tenant's database, as it does of the application's database. The framework numbers its copies, such as `portal_2`, and the tenant's copy gets the same number: `tenant_acme_2`. A database that a `tenant_connection` URL names gets the number too. So tests run in parallel.

`create` builds a copy once, and it stays between test runs. So choose the ID in a test on a server: a new UUID gets a new database in each run. Each test's rows are rolled back, as they are in the application's database. `delete` doesn't drop a database in the `testing` environment. The number makes the name 2 or more characters longer, so keep the IDs in a test short. Give the test databases a prefix of their own, such as `TENANT_DATABASE_PREFIX=test_tenant_`.

On MariaDB 11.6.2 or later, turn off `innodb_snapshot_isolation` on the test server. With it on, which is the default, the framework's `refresh_database` stops some tests with "Record has changed since last read in table 'refreshed_database'". See the framework limits.

`delete` does delete the tenant's directory in a test. Without a fake, that is the directory on the real disk, which your development tenants use too. So fake each disk in a test that deletes a tenant:

```rust
storage::fake("local")?;
storage::fake("public")?;

tenants::delete(&acme).await?;
```

Point a database assertion at the tenant's connection, which is `tenant_` and the ID:

```rust
app.assert_database_count("notes", 1).connection("tenant_acme").await;
```

With one database, run a database assertion on a tenant table in `central`. The framework's assertions read the whole table, with no `tenant_id` condition. So the guard stops them outside `central`, and in `run` too. In `central`, the count spans tenants:

```rust
central(|| app.assert_database_count("projects", 1)).await;
```

### Tenantry's own tests

`cargo test` runs Tenantry's tests on SQLite, in memory. `TENANTRY_TEST_DATABASE` names a database on a server instead:

```sh
TENANTRY_TEST_DATABASE=postgres://postgres:secret@127.0.0.1:5432/tenantry cargo test
TENANTRY_TEST_DATABASE=mysql://root:secret@127.0.0.1:3306/tenantry cargo test
TENANTRY_TEST_DATABASE=mariadb://root:secret@127.0.0.1:3307/tenantry cargo test
```

The account must be able to create databases. The tests create copies of `tenantry`, and databases with the prefix `tenant_` or `tenantry_`.

An application in a test never commits, has one connection to each database, and keeps a tenant's database when it deletes the tenant. So `tests/production.rs` runs its applications in the `production` environment. Each of its tests has databases of its own: `tenantry_<test>` and the tenant databases with that prefix. Without `TENANTRY_TEST_DATABASE`, they are SQLite files in Cargo's temporary directory. It has three kinds of tests:

- **Work at the same moment.** Creates, deletes, and changes of one tenant, and a `delete` while a second set of connections uses the tenant's database.
- **Outages.** For each statement that `create`, `delete`, and `tenants:migrate` send, a test stops that statement, and then that statement and each later one. After each outage, no part of a tenant stays, and the same call works. The test stops a statement before it reaches the database. It doesn't end a connection or a server.
- **Load.** Requests for 6 tenants at the same moment, while other tenants come and go. Each answer must be the tenant's own. `TENANTRY_LOAD_SECONDS` sets how long the load runs, and 2 seconds is the default:

```sh
TENANTRY_LOAD_SECONDS=3600 cargo test --test production many_tenants -- --nocapture
```

One test waits up to 130 seconds for an unused connection to close. It runs only when you ask: `cargo test --test production -- --ignored`.

`tests/migrator.rs` runs Tenantry's migrator and the framework's own on the same migrations, each on a database of its own, and compares their `migrations` tables. The framework's `Migrator` is outside its public API. If a release of the framework changes it, delete that test or port it.

## Limits

- The guard reads the SQL, not the bound values. It checks the ID that `scope` writes into the SQL. A condition with a bound value, such as `Project::tenant_id.eq(id)`, passes whatever tenant it names. So does the `tenant_id` of an insert, which the framework binds. An update can't set `tenant_id` at all, so its bound value moves no row. An upsert whose `unique_by` holds `tenant_id` updates the rows of the tenant that its rows name, so give each row the current tenant's ID. On a table with tenant keys, the guard stops a bound key, in an insert too.
- `scope` writes the tenant's ID into the SQL, so each tenant's query is a statement of its own. A connection keeps 100 prepared statements by default, so with many tenants it prepares a query again more often. On PostgreSQL, MySQL, and MariaDB, that is one more round trip. `statement_cache_capacity` in the connection's URL raises the number, as in `?statement_cache_capacity=500`. A query log shows each tenant's query apart, too. A tenant key is a statement of its own as well, as "Tenant keys" measures.
- On a table without tenant keys, an update or delete by `id` alone passes the guard. Read the model through `scope` first, or give the table tenant keys. Such an update still can't set `tenant_id`. An upsert by `id` alone fails.
- On MySQL and MariaDB, the guard stops each upsert on a tenant table, even when each unique key of the table holds `tenant_id`. The guard reads the SQL, not the table's keys.
- On MySQL, the guard knows the read of a new model only by its place in your code: the line and column of the insert.
- The guard reads the names in the text of the SQL. SQL that builds a name from a text passes, unless "The guard" lists the statement or the function that runs it. That list isn't complete. A function or a procedure of your database that runs SQL from a text passes, as a PL/pgSQL function with `execute`, and so does a function of an extension that isn't in the list. Each can reach the rows of each tenant.
- The guard doesn't see queries that you send through a database driver directly, such as `tokio-postgres`.
- On MySQL and MariaDB, the guard doesn't read the database part of a name. So raw SQL on a tenant's connection reaches another tenant's database by its name, as in `tenant_globex.notes`. A `tenant_connection` with an account for each tenant closes that, as "A database for each tenant" says.
- An application without `TenantryServiceProvider` has no guard. There, a query of a tenant model without `ours` reads each tenant's rows.
- One-database mode still needs a filter and a `central` wrapper by hand. The framework has no model-wide scopes, so each query names its condition. [`ROADMAP.md`](ROADMAP.md) says which parts Tenantry writes, and which parts stay yours.
- A deleted tenant's values in a shared cache store or in Redis stay until they expire, or until the store is flushed. A new tenant with the same ID reads none of them. See the framework limits.
- On MySQL with `enforce_gtid_consistency` ON, which is the default of MySQL 26.10, `delete` can't delete the rows of a tenant table without transactions, such as one of the `MEMORY` or `MyISAM` engine. MySQL refuses that statement in a transaction, so `delete` returns the server's error, and the tenant stays, down. Move the table to InnoDB, and delete the tenant again.
- `delete` sends one statement for each tenant table, in one transaction. A tenant with many rows holds the transaction until each statement ends. Other work can wait for it then. A statement that reads the tenant's rows with a lock, such as one that the server runs as a scan of a tenant table, waits for the end of the `delete`. On MySQL and MariaDB, the server lowers its estimate of a table's rows by one for each row that the `delete` marks, at once, before the `delete` commits. So when the tenant holds most of a table's rows, the server can run another statement of that table, which used an index before, as a scan, and that scan waits for the end of the `delete`. An index hint in that statement, such as `FORCE INDEX`, keeps its index. `STATS_AUTO_RECALC` and `innodb_stats_include_delete_marked` don't change the estimate. An insert of a value that a unique key holds in a row of the tenant, such as its domain, waits for the end of the `delete`, and succeeds when the `delete` commits.
- A `delete` whose future is dropped commits nothing. The framework closes its connection. The server keeps the session and its locks until the statement that runs ends, or until its wait for a lock times out, and then rolls the transaction back.
- When the connection to the database drops during a statement outside a transaction, `laravel-rust` runs the statement once more, writes too. When the first run committed, the second one can fail or find nothing to do. Then `add_domain` returns `DomainTaken` for a domain that it added, `remove_domain` returns `UnknownDomain` for a domain that it removed, and `impersonation::finish` refuses a token that nobody used, so call `start` again. A tenant migration that takes a `&Connection` runs outside a transaction. So a write in it that must not repeat, such as an `UPDATE` that adds to a number, can run twice.
- On MySQL and MariaDB, `delete` opens one more connection to your application's database, for its transaction. A server at its connection limit refuses it. Then `delete` returns the server's error before its transaction begins, the tenant stays, down, and a second `delete` does the rest.
- A tenant model on a connection that isn't the application's loses its rows in a statement on that connection, which commits apart from the transaction. A `delete` that fails after that statement keeps the tenant without those rows.
- In one database, work as a tenant needs no row in the `tenants` table. It reads the generation of the tenant's gate for `key`, and runs without a gate. So a job, or a request that started before the `delete`, can write a row after the `delete` removes the rows, and a new tenant with the same ID reads it. A foreign key from the tenant column to `tenants.id` refuses such a row.
- With a database for each tenant, a `delete` stops the work of the old tenant only in its own process. A job, or a request that started before the `delete` in another process, reaches the tenant's database by its name. So it can write a row in the database of a new tenant with the same ID. On a server, the new database takes longer to build, so such a statement usually fails first. A package's transaction that ends with `redhaven_tenant_contract::hold` commits nothing there, because `hold` gives `Gone`.
- On PostgreSQL, the `delete` of an ID beyond the range of a `tenant_table`'s integer column fails, such as `3000000000` on an `integer` column. Name the table with `tenant_model`, whose field gives the type.
- `delete` skips a tenant table that isn't there at that moment. On MySQL and MariaDB, a migration that renames a tenant table and creates it again commits each step, so a `delete` between the steps skips the table. Run such a migration while no tenant is deleted.
- MySQL and MariaDB commit each schema statement on its own. When a tenant migration stops after it made a table, and before Tenantry records the migration, each later run fails with "Table already exists". A `create` without `.id` drops that database, so call `create` again. With `.id`, drop the tenant's database first. For a tenant with data, remove what the migration made, and run `tenants:migrate` again. PostgreSQL and SQLite undo the whole migration.

### Framework limits

Tenantry can't close these gaps. Each one needs a change in the framework.

| What is missing in the framework | Result |
| --- | --- |
| A `database` feature that compiles without a driver. | Tenantry alone builds only with one of its driver features. In an application, the application's `laravel-rust` gives the driver. |
| A hook around every job, or at dispatch. A context value that belongs to one task, not to the whole request. | A job carries its tenant ID and names the `in_tenant` middleware. |
| A cache prefix or a disk root that can change for each request. A key prefix on a Redis connection. A way for a package to wrap a built-in cache store: `CacheManager` gives out a `Repository`, which hides the store. | You call `key` and `path` yourself. `throttle` does it for a route's rate limit. |
| A cache that removes the values of one prefix, or cache tags. The cache has `forget` for one key and `flush` for the whole store. | `tenants::delete` leaves the tenant's `key` values in a shared store until they expire. `key` puts the tenant's generation in each key, so a new tenant with the same ID reads none of them. |
| A hook that names the channels of a broadcast. | You put the tenant in each channel name, and check it with `is`. |
| Configuration that can change for each request. The configuration is one value for the application. | No configuration for each tenant. Read a tenant's values with `tenant().await?.get("key")`, and pass them on. |
| A URL root outside a request other than `APP_URL`. | You call `Tenant::url` in jobs and commands. |
| A session store that deletes a user's other sessions for one tenant only. A package can add a session driver, but it can't wrap the built-in `database` driver. | With one shared `sessions` table and the same user ID in two tenants, a password change in one tenant logs out the other. Sessions in the tenant's database are safe. |
| Migrations that roll back. | No `tenants:rollback`. |
| A way for a package to run another command in-process. | No `tenants:run`. Use `tenants:migrate` and `tenants:seed`. |
| Background work that a shutdown still admits after it starts, and pools that stay open for it. `laravel::task::background` admits none then. | When a request ends early during a shutdown, or the shutdown cuts it off, its `TenantLeft` listeners can fail, or not finish. |
| A migrator that locks across processes. | Tenantry takes a lock of its own for the tenant's database: an advisory lock on PostgreSQL, `GET_LOCK` on MySQL and MariaDB, and a lock on the file `<database>-tenantry` beside a SQLite file. |
| A `refresh_database` that works with MariaDB's `innodb_snapshot_isolation`, which is on from MariaDB 11.6.2. MariaDB stops the delete in the framework's `refreshed_database` table with error 1020. | Some tests fail when the application boots. Turn the setting off on the test server: `SET GLOBAL innodb_snapshot_isolation = OFF`. |
| The name of a test's copy of the database. | Tenantry asks the database for its name, with one query for each tenant in each test. |
| A host of `None` for a `Host` header that isn't a host. `Request::host` gives `localhost` then. | Such a request equals a request for `localhost`. Keep `localhost` a central domain, or give it to no tenant. |
| The bound values of a builder query in the statement hook. `QueryInfo` shows a value only when the query binds it with `bind_visible`, which the builder doesn't have. | `scope` writes the tenant's ID into the SQL, so that the guard can read it. So each tenant's query is a prepared statement of its own. The guard can't read a bound value, so it passes a condition with one, whatever tenant it names. A tenant key writes itself as text, so the guard reads it. |
| A public migrator, and a public seeder registry. The framework's `Migrator` and the seeders of `db:seed` are outside its public API. | Tenantry has a migrator of its own, and takes the tenant seeders from `tenant_seeder`. It uses only the framework's public API. `tests/migrator.rs` alone runs the framework's `Migrator`, to check that both write the same `migrations` table. A seeder that two seeders call runs twice in `tenants:seed`. |
