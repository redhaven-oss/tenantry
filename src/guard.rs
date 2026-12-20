//! The guard on each statement: the check of `redhaven_tenantry_guard`, and the check of the
//! tenant of its connection, in the scope of the work that sends the statement.

use std::fmt;
use std::panic::Location;

use laravel::db::{self, QueryInfo};
pub use redhaven_tenantry_guard::TenantTable;
use redhaven_tenantry_guard::{Driver, Guard, Stopped, Unscoped, Violation, moves_the_connection};

use crate::tenant::{self, Scope};
use crate::{Error, model};

pub(crate) fn of(tables: Vec<TenantTable>) -> Option<Guard> {
    let mut models = model::tables().peekable();
    if tables.is_empty() && models.peek().is_none() {
        return None;
    }
    Some(models.fold(Guard::new(tables), Guard::close))
}

/// What a query of a tenant table has in place of the tenant condition. [`Error::Unscoped`]
/// names it, with its fix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TenantCondition {
    /// No condition on the tenant column, as in `Project::query()` and `Project::find(id)`.
    Missing,
    /// A condition on the tenant column under `OR` or `NOT`, or other than
    /// `tenant_id = <the tenant>`. It can match the rows of other tenants.
    Loose,
    /// `1 = 1`, which [`scope`](crate::scope) writes in [`central`](crate::central). A query built
    /// in `central` has it.
    EachRow,
    /// `0 = 1`, which [`scope`](crate::scope) writes outside both [`run`](crate::run) and
    /// [`central`](crate::central). A query built before `run` has it.
    NoRow,
    /// A unique key without the tenant column, as the `unique_by` of an upsert on PostgreSQL or
    /// SQLite. The upsert updates the row with the same key, which can be another tenant's.
    UniqueKey,
    /// Any unique key of the table. An upsert on MySQL or MariaDB updates the row with the same
    /// value of any unique key, whatever its `unique_by` names, and a replace deletes it. That row
    /// can be another tenant's.
    AnyUniqueKey,
    /// A bound key of a table with tenant keys, as in `find(&key)`, or in the values of an insert.
    /// The SQL doesn't hold the key, so the guard can't read its tenant. A
    /// [`TenantKey`](crate::TenantKey) itself writes its text, as in `find(key)`.
    BoundKey,
    /// No condition that compares a key of a [join table](TenantTable::join) with a key of the
    /// tenant, as in raw SQL on the join table. A `belongs_to_many` writes `label_id = 'acme.01jf…'`.
    MissingKey,
}

pub(crate) fn check_connection(query: &QueryInfo) -> laravel::Result<()> {
    if let Some(tenant) = tenant::lost_its_database(&query.connection) {
        let location = query.location;
        return Err(Error::LostTenantDatabase { tenant, location }.into());
    }
    let Some((tenant, other)) = tenant::in_another_tenant(&query.connection) else {
        return Ok(());
    };
    let location = query.location;

    Err(Error::OtherTenantDatabase {
        tenant,
        other,
        location,
    }
    .into())
}

pub(crate) fn check(guard: &Guard, query: &QueryInfo) -> laravel::Result<()> {
    let driver = driver(query.driver);
    if let Some(table) = guard.closed(driver, &query.sql) {
        let model = model::of_table(table);
        let (table, location) = (table.to_owned(), query.location);
        return Err(Error::UnnamedTenantModel {
            model,
            table,
            location,
        }
        .into());
    }
    let scope = Scope::current();
    let tenant = match &scope {
        Some(Scope::Central) => return Ok(()),
        Some(Scope::Tenant(id, ..)) => Some(id.as_str()),
        None => None,
    };
    let Err(Stopped {
        violation,
        table,
        column,
    }) = guard.check(driver, &query.sql, query.location, tenant)
    else {
        return Ok(());
    };

    let location = query.location;
    Err(match (violation, scope) {
        (Violation::Unchecked, _) => Error::Unchecked { table, location },
        (_, None) => Error::Outside { table, location },
        (Violation::Query(unscoped), _) => Error::Unscoped {
            table,
            column,
            location,
            condition: match unscoped {
                Unscoped::Missing => TenantCondition::Missing,
                Unscoped::Loose => TenantCondition::Loose,
                Unscoped::EachRow => TenantCondition::EachRow,
                Unscoped::NoRow => TenantCondition::NoRow,
                Unscoped::UniqueKey => TenantCondition::UniqueKey,
                Unscoped::AnyUniqueKey => TenantCondition::AnyUniqueKey,
                Unscoped::BoundKey => TenantCondition::BoundKey,
                Unscoped::MissingKey => TenantCondition::MissingKey,
            },
        },
        (Violation::OtherTenant, _) => Error::OtherTenant {
            table,
            column,
            location,
        },
        (Violation::Insert, _) => Error::UnscopedInsert {
            table,
            column,
            location,
        },
        (Violation::Move | Violation::MoveKey, _) => Error::MovesRows {
            table,
            column,
            location,
        },
    }
    .into())
}

fn driver(driver: db::Driver) -> Driver {
    match driver {
        db::Driver::Sqlite => Driver::Sqlite,
        db::Driver::Postgres => Driver::Postgres,
        db::Driver::MySql => Driver::MySql,
        db::Driver::MariaDb => Driver::MariaDb,
    }
}

pub(crate) fn keep_the_database(query: &QueryInfo) -> laravel::Result<()> {
    let on_a_tenants_connection = tenant::is_a_tenants_connection(&query.connection);
    if on_a_tenants_connection && moves_the_connection(driver(query.driver), &query.sql) {
        let (connection, location) = (query.connection.clone(), query.location);
        return Err(Error::MovesConnection {
            connection,
            location,
        }
        .into());
    }
    Ok(())
}

pub(crate) fn unscoped(
    condition: TenantCondition,
    column: &str,
    location: &Location<'_>,
) -> String {
    let in_run = "build the query in the closure of `redhaven_tenantry::run`";
    let through_ours = "update the tenant's rows through `ours()`, and insert the new ones";
    match condition {
        TenantCondition::Missing => {
            let missing = format!(
                "without a `{column}` condition; start it from the tenant model's `ours()`, such as \
                 `ours().find(id)` in place of `find(id)`, or filter it with \
                 `redhaven_tenantry::scope`, or run it in `redhaven_tenantry::central`"
            );
            if in_the_framework(location.file()) {
                return missing;
            }
            format!(
                "{missing}; if a model's `update_values` sent it, its update ran; update the row \
                 with `ours().filter(..).update_values(..)` in place of the model's `update_values`"
            )
        }
        TenantCondition::Loose => format!(
            "with its `{column}` condition under `OR` or `NOT`, or other than \
             `{column} = <the tenant>`, so it can reach the rows of other tenants; join \
             `redhaven_tenantry::scope` to the other conditions with `&`, or give it a `filter` of \
             its own"
        ),
        TenantCondition::EachRow => format!(
            "with `1 = 1` in place of a `{column}` condition; `ours` and `scope` write `1 = 1` in \
             `central`, so a query built in `central` has it; {in_run}"
        ),
        TenantCondition::NoRow => format!(
            "with `0 = 1` in place of a `{column}` condition; `ours` and `scope` write `0 = 1` \
             outside both `run` and `central`, so a query built before `run` has it; {in_run}"
        ),
        TenantCondition::UniqueKey => format!(
            "with a unique key in place of a `{column}` condition, so the update of the upsert can \
             reach the row of another tenant; put `{column}` in its `unique_by`, with a unique \
             index on those columns, or {through_ours}"
        ),
        TenantCondition::AnyUniqueKey => format!(
            "with any unique key in place of a `{column}` condition: an upsert on MySQL or MariaDB \
             updates the row with the same value of any unique key, whatever its `unique_by` names, \
             and a replace deletes it, so it can reach the row of another tenant; {through_ours}"
        ),
        TenantCondition::BoundKey => format!(
            "with a bound key in place of a `{column}` condition, so the guard can't read the \
             tenant of the key; pass the `TenantKey` itself, which writes its text, such as \
             `find(key)` in place of `find(&key)`, or start the query from the tenant model's \
             `ours()`"
        ),
        TenantCondition::MissingKey => format!(
            "without a condition that compares one of its keys with a key of the tenant, such as \
             `{column} = <a key of the tenant>`; read and write it through the `belongs_to_many` \
             of a tenant model, which writes that condition, or run it in \
             `redhaven_tenantry::central`"
        ),
    }
}

pub(crate) struct At(pub(crate) &'static Location<'static>);

impl fmt::Display for At {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if in_the_framework(self.0.file()) {
            formatter.write_str("of a framework function, such as a model's `get` or `find`,")
        } else {
            write!(formatter, "at {}", self.0)
        }
    }
}

fn in_the_framework(file: &str) -> bool {
    let folders: Vec<&str> = file.split(['/', '\\']).collect();
    let package = folders
        .iter()
        .rposition(|folder| *folder == "src")
        .and_then(|src| folders.get(src.checked_sub(1)?));
    package.is_some_and(|package| named(package, "laravel-rust"))
        || folders.iter().any(|folder| named(folder, "rust-framework"))
}

fn named(folder: &str, name: &str) -> bool {
    folder
        .strip_prefix(name)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

#[cfg(test)]
mod tests {
    use super::in_the_framework;

    #[test]
    fn a_file_of_a_package_of_the_framework_is_in_the_framework() {
        for file in [
            "/home/a/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/laravel-rust-database-0.4.0/src/model/query.rs",
            "/home/a/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/laravel-rust-0.4.0/src/testing/database.rs",
            r"C:\Users\a\.cargo\registry\src\index.crates.io-1949cf8c6b5b557f\laravel-rust-database-0.4.0\src\model\query.rs",
            "laravel-rust-database-0.4.0/src/model/query.rs",
            "vendor/laravel-rust-database/src/model/query.rs",
            "vendor/laravel-rust/src/testing/database.rs",
            "/home/a/.cargo/git/checkouts/rust-framework-5f1c2a9b3d4e6f70/6b8dcc1/crates/database/src/model/query.rs",
            "target/canary/rust-framework/crates/database/src/model/query.rs",
            "target/canary/rust-framework/src/testing/database.rs",
        ] {
            assert!(in_the_framework(file), "{file}");
        }
    }

    #[test]
    fn a_file_of_the_application_or_of_another_package_isnt_in_the_framework() {
        for file in [
            "tests/guard.rs",
            "src/http/handlers.rs",
            "crates/billing/src/lib.rs",
            "/home/a/Code/laravel-rust/shared/src/lib.rs",
            "/home/a/laravel-rustacean/src/lib.rs",
            "/home/a/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/redhaven-tenantry-0.5.0/src/binding.rs",
            "/home/a/Code/rust-frameworks/app/src/main.rs",
            "src",
        ] {
            assert!(!in_the_framework(file), "{file}");
        }
    }
}
