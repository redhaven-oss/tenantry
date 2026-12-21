//! Which tenant the running work is for.
//!
//! This crate is the agreement between a tenancy package and the packages that hold tenant data.
//! The two never depend on each other. Each depends on this crate alone.
//!
//! The work is in one of three states, a [`Current`]: in a tenant, in central, or outside both.
//! Central is work for the platform, and for no tenant. Outside is work in neither.
//!
//! - The tenancy package calls [`enter`] and [`tenancy!`], and may set [`Tenancy::visits`].
//! - A package with tenant data calls [`current`], [`tenancy()`] and [`tenant_table!`].
//! - A package that runs work in the background calls [`list`], [`run`], [`hold`] and
//!   [`connection`].
//!
//! An application calls none of them. It uses the functions of its tenancy package.
//!
//! # A tenancy package writes
//!
//! A tenancy package says which tenant the work is for. It submits one [`Tenancy`] with
//! [`tenancy!`], and runs each piece of work in a scope with [`enter`]. A task from `tokio::spawn`
//! starts outside each scope. So the tenancy package reads [`current`] before it spawns, and
//! enters that state again in the task. `enter` with [`Current::Outside`] leaves a scope.
//!
//! A tenancy package that deletes a tenant deletes that tenant's rows in each table of
//! [`tenant_tables`], before the tenant's ID can be used again. Else a new tenant with the same ID
//! reads the old tenant's rows.
//!
//! ```
//! use redhaven_tenant_contract::{Current, Id, Tenancy};
//!
//! redhaven_tenant_contract::tenancy!(Tenancy::new("my-tenancy"));
//!
//! async fn for_tenant(tenant: &str) {
//!     let state = Current::Tenant(Id::from(tenant));
//!     redhaven_tenant_contract::enter(state.clone(), async {
//!         assert_eq!(redhaven_tenant_contract::current(), state);
//!     })
//!     .await;
//! }
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! #     for_tenant("acme").await;
//! # }
//! ```
//!
//! # A package with tenant data reads
//!
//! A package that holds rows of tenants reads [`current`] before it reads or writes them. It
//! submits each table that holds them, with its tenant column, with [`tenant_table!`]. The tenancy
//! package reads those with [`tenant_tables`], to find each row of a tenant.
//!
//! [`Current::Outside`] is not [`Current::Central`]. Never read it as `Central`. When
//! [`tenancy()`] is `Some`, work outside both is a mistake: refuse it. When `tenancy` is `None`, the
//! program runs no tenants, and all work is outside.
//!
//! `tenancy()` is `Some` only in a program that uses the tenancy package. So a package checks its
//! rules for tenants in a test only when that test's program uses the tenancy package too.
//!
//! ```
//! use redhaven_tenant_contract::{Current, Id, TenantTable};
//!
//! redhaven_tenant_contract::tenant_table!(TenantTable::new("events", "tenant_id"));
//!
//! /// The tenant of a new row. `None` is a row of no tenant.
//! fn tenant_of_a_new_row() -> Result<Option<Id>, &'static str> {
//!     match redhaven_tenant_contract::current() {
//!         Current::Tenant(id) => Ok(Some(id)),
//!         Current::Central => Ok(None),
//!         _ if redhaven_tenant_contract::tenancy().is_none() => Ok(None),
//!         _ => Err("the work is in no tenant and not in central"),
//!     }
//! }
//! ```
//!
//! # Background work reaches tenants
//!
//! A package that runs work in the background for each tenant reaches the tenants through the
//! tenancy package. It pages through their IDs with [`list`], and runs work in a tenant's scope
//! with [`run`]. A transaction of that work that wrote tenant data calls [`hold`] last, just before
//! `COMMIT`. [`connection`] names the connection to the tenant's own database, if it has one.
//!
//! A tenancy package lets it do so with [`Tenancy::visits`]. When its `Tenancy` has no `visits`,
//! `run` and `list` give `Err`, `hold` gives `Err` outside central work, and `connection` gives
//! `None`. With no tenancy package, `run` enters the scope and runs the work, `hold` gives `Yes`,
//! `connection` gives `None`, and `list` gives no ID.
//!
//! `hold` gives `Yes` in central work, and calls no tenancy package there. It calls the `hold` of
//! the tenancy package only in a tenant's scope and outside every scope.
//!
//! A package marks a tenant table with [`TenantTable::locked_first`] when some of its transactions
//! lock one row of the tenant in that table before they write any other row of the tenant.
//!
//! ```standalone_crate
//! use redhaven_tenant_contract::{Current, Reach, Work};
//!
//! /// The tenants that the work reached. `Later`, `Gone`, and a variant it doesn't know aren't.
//! async fn visit_each_tenant() -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
//!     let mut reached = 0;
//!     let mut after = None;
//!     loop {
//!         let page = redhaven_tenant_contract::list(after, 100).await?;
//!         let Some(last) = page.last().cloned() else {
//!             return Ok(reached);
//!         };
//!         for id in page {
//!             let work: Work = Box::pin(async {});
//!             if redhaven_tenant_contract::run(Current::Tenant(id), work).await? == Reach::Yes {
//!                 reached += 1;
//!             }
//!         }
//!         after = Some(last);
//!     }
//! }
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! #     assert_eq!(visit_each_tenant().await.unwrap(), 0);
//! # }
//! ```
//!
//! # A tenant's ID
//!
//! A tenant's ID is text of 1 to 63 characters, never empty. [`Id`] checks nothing, so the tenancy
//! package keeps the rule. A package with tenant data may refuse an ID outside it.
//!
//! # 1.x, and no 2.0
//!
//! A second major version would be a second copy of this crate in a build. Each copy holds its own
//! scope. The tenancy package would write one, and the other package would read `Outside` from the
//! other. So this crate is 1.x from its first release, and has no 2.0. `links` in its `Cargo.toml`
//! keeps it to one copy in a build: Cargo fails on a second.
//!
//! So a 1.x release only adds. Its public API names no type of another crate, has no public
//! field, and has no error type. A later 1.x release adds abilities to [`Tenancy`] through
//! `const fn` methods, and a tenancy package that doesn't set them stays as it is.

#![warn(
    missing_docs,
    unreachable_pub,
    clippy::allow_attributes,
    clippy::dbg_macro,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::let_underscore_must_use,
    clippy::panic,
    clippy::print_stderr,
    clippy::print_stdout,
    clippy::todo,
    clippy::unimplemented,
    clippy::unwrap_used
)]

mod current;
mod id;
mod tenancy;
mod tenant_table;
mod visit;

pub use self::current::{Current, current, enter};
pub use self::id::Id;
pub use self::tenancy::{Tenancy, connection, hold, list, run, tenancy};
pub use self::tenant_table::{TenantTable, tenant_tables};
pub use self::visit::{Listing, Reach, Reaching, Work};

#[doc(hidden)]
pub mod __private {
    pub use inventory;
}
