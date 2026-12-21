use crate::id::Id;

tokio::task_local! {
    static SCOPE: Current;
}

/// Where the running work is.
///
/// A later 1.x release may add a variant. So a `match` on it needs a `_` arm. Treat that arm as
/// [`Outside`](Self::Outside): refuse the work.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Current {
    /// The work is for this tenant.
    Tenant(Id),
    /// The work is for the platform, and for no tenant.
    Central,
    /// The work is in no tenant and not in central.
    ///
    /// It is not [`Central`](Self::Central). Never read it as `Central`. In a program with a
    /// tenancy package, work outside both is a mistake: refuse it. In a program with none,
    /// all work is outside, and no tenant's rows need to be kept apart.
    Outside,
}

/// Where the running work is: in a tenant, in central, or outside both.
///
/// It is [`Current::Outside`] outside each scope. A task from `tokio::spawn`, and a thread, start
/// outside each scope.
#[must_use]
pub fn current() -> Current {
    SCOPE.try_with(Clone::clone).unwrap_or(Current::Outside)
}

/// For a tenancy package only: runs `work` in `state`.
///
/// `work` sees `state` until it ends. An inner scope wins until it ends. A task that `work`
/// spawns starts outside. `Current::Outside` leaves the scope around it.
///
/// The future does nothing until it is awaited. It is `work` and the state, and no larger. It is
/// `Send` when `work` is `Send`, and needs no `Unpin`.
///
/// A tenancy package enters a scope. A package that holds tenant data never calls this: it reads
/// [`current`]. An application never calls this either: it uses the functions of its tenancy
/// package. Else the tenancy package would hold another tenant than the scope says.
pub fn enter<F: Future>(state: Current, work: F) -> impl Future<Output = F::Output> {
    SCOPE.scope(state, work)
}
