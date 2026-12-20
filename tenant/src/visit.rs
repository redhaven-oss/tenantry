use std::error::Error;
use std::pin::Pin;

use crate::id::Id;

/// Work that a tenancy package runs in a scope; the package awaits it once, inside the scope.
pub type Work = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// What [`run`](crate::run) and [`hold`](crate::hold) give: whether the work reached the tenant, or
/// the package's error.
pub type Reaching =
    Pin<Box<dyn Future<Output = Result<Reach, Box<dyn Error + Send + Sync>>> + Send + 'static>>;

/// What [`list`](crate::list) gives: tenant IDs in the tenancy package's order, or its error.
pub type Listing =
    Pin<Box<dyn Future<Output = Result<Vec<Id>, Box<dyn Error + Send + Sync>>> + Send + 'static>>;

/// Whether work reached a tenant. Treat a variant you don't know as `Later`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reach {
    /// `run` ran the work to its end; `hold` lets the caller's transaction commit.
    Yes,
    /// Other work holds the tenant for a moment; nothing ran, or the caller rolls back. Try again
    /// soon.
    Later,
    /// The tenant isn't there, or its ID now names another tenant; nothing ran, or the caller rolls
    /// back.
    Gone,
}
