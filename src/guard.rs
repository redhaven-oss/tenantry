//! The guard on each statement: the check of `laravel_tenantry_guard`, in the scope of the work
//! that sends the statement.

use laravel::db::{self, QueryInfo};
pub use laravel_tenantry_guard::TenantTable;
use laravel_tenantry_guard::{Driver, Guard, Stopped, Violation};

use crate::tenant::Scope;
use crate::{Error, model};

pub(crate) fn of(tables: Vec<TenantTable>) -> Option<Guard> {
    let mut models = model::tables().peekable();
    if tables.is_empty() && models.peek().is_none() {
        return None;
    }
    Some(models.fold(Guard::new(tables), Guard::close))
}

pub(crate) fn check(guard: &Guard, query: &QueryInfo) -> laravel::Result<()> {
    let driver = match query.driver {
        db::Driver::Sqlite => Driver::Sqlite,
        db::Driver::Postgres => Driver::Postgres,
        db::Driver::MySql => Driver::MySql,
        db::Driver::MariaDb => Driver::MariaDb,
    };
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
        Some(Scope::Tenant(id, _)) => Some(id.as_str()),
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
        (_, None) => Error::Outside { table, location },
        (Violation::Query, _) => Error::Unscoped {
            table,
            column,
            location,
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
        (Violation::Unchecked, _) => Error::Unchecked { table, location },
    }
    .into())
}
