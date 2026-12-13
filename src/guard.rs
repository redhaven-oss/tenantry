//! The guard on each statement: the check of `laravel_tenantry_guard`, in the scope of the work
//! that sends the statement.

use laravel::db::{self, QueryInfo};
use laravel_tenantry_guard::{Driver, Stopped, Unscoped, Violation};
pub use laravel_tenantry_guard::{Guard, TenantTable};

use crate::Error;
use crate::tenant::Scope;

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
}

pub(crate) fn check(guard: &Guard, query: &QueryInfo) -> laravel::Result<()> {
    let scope = Scope::current();
    let tenant = match &scope {
        Some(Scope::Central) => return Ok(()),
        Some(Scope::Tenant(id, _)) => Some(id.as_str()),
        None => None,
    };
    let driver = match query.driver {
        db::Driver::Sqlite => Driver::Sqlite,
        db::Driver::Postgres => Driver::Postgres,
        db::Driver::MySql => Driver::MySql,
        db::Driver::MariaDb => Driver::MariaDb,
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
        (Violation::Query(unscoped), _) => Error::Unscoped {
            table,
            column,
            location,
            condition: match unscoped {
                Unscoped::Missing => TenantCondition::Missing,
                Unscoped::Loose => TenantCondition::Loose,
                Unscoped::EachRow => TenantCondition::EachRow,
                Unscoped::NoRow => TenantCondition::NoRow,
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
        (Violation::Move, _) => Error::MovesRows {
            table,
            column,
            location,
        },
        (Violation::Unchecked, _) => Error::Unchecked { table, location },
    }
    .into())
}

pub(crate) fn unscoped(condition: TenantCondition, column: &str) -> String {
    let in_run = "build the query in the closure of `laravel_tenantry::run`";
    match condition {
        TenantCondition::Missing => format!(
            "without a `{column}` condition; start it from the tenant model's `ours()`, such as \
             `ours().find(id)` in place of `find(id)`, or filter it with `laravel_tenantry::scope`, \
             or run it in `laravel_tenantry::central`"
        ),
        TenantCondition::Loose => format!(
            "with its `{column}` condition under `OR` or `NOT`, or other than \
             `{column} = <the tenant>`, so it can reach the rows of other tenants; join \
             `laravel_tenantry::scope` to the other conditions with `&`, or give it a `filter` of \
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
    }
}
