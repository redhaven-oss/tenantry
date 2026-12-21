use std::error::Error;
use std::future::{Ready, ready};

use crate::current::{Current, current, enter};
use crate::id::Id;
use crate::visit::{Listing, Reach, Reaching, Work};

/// What a tenancy package says about itself.
///
/// Its fields are private, so a 1.x release can add to it. A tenancy package submits one with
/// [`tenancy!`](crate::tenancy!).
///
/// A tenancy package has two duties beside its scopes. Each tenant's ID is text of 1 to 63
/// characters, never empty. When it deletes a tenant, it deletes that tenant's rows in each table
/// of [`tenant_tables`](crate::tenant_tables), before the ID can be used again. Else a new tenant
/// with the same ID reads the old tenant's rows.
pub struct Tenancy {
    name: &'static str,
    visits: Option<Visits>,
}

#[derive(Clone, Copy)]
struct Visits {
    run: fn(Current, Work) -> Reaching,
    hold: fn() -> Reaching,
    connection: fn() -> Option<String>,
    list: fn(Option<Id>, u32) -> Listing,
}

impl Tenancy {
    /// A tenancy package named `name`, such as the name of its crate.
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self { name, visits: None }
    }

    /// Lets background work reach the package's tenants: `run` runs work in a scope, `hold` says
    /// whether a transaction that wrote the scope's tenant data may commit, `connection` names the
    /// connection to the scope's tenant's own database, and `list` pages through the tenants' IDs.
    #[must_use]
    pub const fn visits(
        self,
        run: fn(Current, Work) -> Reaching,
        hold: fn() -> Reaching,
        connection: fn() -> Option<String>,
        list: fn(Option<Id>, u32) -> Listing,
    ) -> Self {
        Self {
            name: self.name,
            visits: Some(Visits {
                run,
                hold,
                connection,
                list,
            }),
        }
    }

    /// The name of the tenancy package.
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.name
    }
}

inventory::collect!(Tenancy);

/// The tenancy package of this program, if one is linked. `None` means the program runs no tenants.
///
/// It is `Some` from before `main`, with no boot step, in each program that links a crate that
/// submits a [`Tenancy`]. A crate is linked when the program uses it. So it is `Some` only in a
/// program that uses the tenancy package. A package checks its rules for tenants in a test only
/// when that test's program uses the tenancy package too.
///
/// It allocates nothing, so a package can call it on each request.
///
/// # Panics
///
/// When two tenancy packages are linked. A program has one. The message names each, in order.
#[must_use]
pub fn tenancy() -> Option<&'static Tenancy> {
    let mut linked = inventory::iter::<Tenancy>.into_iter();
    let first = linked.next();
    if linked.next().is_some() {
        two_tenancies();
    }
    first
}

#[expect(
    clippy::panic,
    reason = "the scope of one tenancy package would hold the tenants of the other"
)]
fn two_tenancies() -> ! {
    let mut names: Vec<&str> = inventory::iter::<Tenancy>
        .into_iter()
        .map(|tenancy| tenancy.name)
        .collect();
    names.sort_unstable();
    panic!(
        "{} tenancy packages are linked: `{}`. A program has one. Remove the others from its \
         `Cargo.toml`.",
        names.len(),
        names.join("`, `"),
    );
}

/// Runs `work` in the scope `current` through the tenancy package; with no package, enters the
/// scope and runs it.
///
/// # Panics
///
/// When two tenancy packages are linked. A program has one. The message names each, in order.
pub fn run(current: Current, work: Work) -> Reaching {
    match registered() {
        None => Box::pin(async move {
            enter(current, work).await;
            Ok(Reach::Yes)
        }),
        Some(Ok(visits)) => (visits.run)(current, work),
        Some(Err(name)) => Box::pin(without_visits(name)),
    }
}

/// Call it last in a transaction that wrote the scope's tenant data, on the connection that wrote
/// it, just before `COMMIT`: `Yes` means commit, and a delete of the tenant then removes what
/// commits; anything else means roll back. It never waits for a row lock. Like any statement, it
/// can wait for a schema change of the package's tables. It can give `Err` with the database's own
/// error, for example a serialization failure in a transaction whose snapshot is older than the
/// tenant's delete; roll back and treat it as `Gone`. `Yes` in central work and with no package.
///
/// # Panics
///
/// When two tenancy packages are linked. A program has one. The message names each, in order.
pub fn hold() -> Reaching {
    match registered() {
        None => Box::pin(ready(Ok(Reach::Yes))),
        Some(_) if matches!(current(), Current::Central) => Box::pin(ready(Ok(Reach::Yes))),
        Some(Ok(visits)) => (visits.hold)(),
        Some(Err(name)) => Box::pin(without_visits(name)),
    }
}

/// The name of the connection to the scope's tenant's own database, if it has one; `None` in
/// central work, with no package, and with one database for all tenants.
///
/// # Panics
///
/// When two tenancy packages are linked. A program has one. The message names each, in order.
#[must_use]
pub fn connection() -> Option<String> {
    let visits = registered()?.ok()?;
    (visits.connection)()
}

/// Up to `limit` tenant IDs after `after`; empty past the last. The order is the tenancy package's
/// own, and the same on each call, so a page that starts after the last ID of the page before
/// skips no tenant and gives none twice.
///
/// # Panics
///
/// When two tenancy packages are linked. A program has one. The message names each, in order.
pub fn list(after: Option<Id>, limit: u32) -> Listing {
    match registered() {
        None => Box::pin(ready(Ok(Vec::new()))),
        Some(Ok(visits)) => (visits.list)(after, limit),
        Some(Err(name)) => Box::pin(without_visits(name)),
    }
}

fn registered() -> Option<Result<Visits, &'static str>> {
    tenancy().map(|tenancy| tenancy.visits.ok_or(tenancy.name))
}

fn without_visits<T>(name: &'static str) -> Ready<Result<T, Box<dyn Error + Send + Sync>>> {
    ready(Err(format!(
        "The tenancy package `{name}` lets no background work reach its tenants: its `Tenancy` has \
         no `visits`. Use a release of `{name}` that calls `Tenancy::visits`."
    )
    .into()))
}

/// Submits a [`Tenancy`] at link time.
///
/// Only a tenancy package calls it, once, outside each function. Its argument is a constant.
///
/// ```
/// redhaven_tenant_contract::tenancy!(redhaven_tenant_contract::Tenancy::new("my-tenancy"));
/// ```
#[macro_export]
macro_rules! tenancy {
    ($tenancy:expr) => {
        $crate::__private::inventory::submit! {
            {
                let tenancy: $crate::Tenancy = $tenancy;
                tenancy
            }
        }
    };
}
