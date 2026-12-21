//! The tenant that the current work runs as.

use std::any::TypeId;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use laravel::context::Context;
use laravel::db::{self, Condition, IntoExpr};
use laravel::event::{self, Event};
use laravel::task;
use redhaven_tenant_contract::{Current, Id};
use serde::de::{self, Deserialize, DeserializeOwned, Deserializer};
use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::{Error, Tenancy};

pub(crate) fn stop_on_a_second_tenancy_package() {
    let _linked = redhaven_tenant_contract::tenancy();
}

tokio::task_local! {
    static SCOPE: Scope;
}

#[derive(Clone)]
pub(crate) enum Scope {
    Tenant(TenantId, Option<Arc<Tenant>>, Option<Generation>),
    Central,
}

pub(crate) type Generation = Arc<str>;

impl Scope {
    pub(crate) fn current() -> Option<Self> {
        SCOPE.try_with(Clone::clone).ok()
    }
}

/// A tenant of the application.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Tenant {
    /// The ID that [`run`](crate::run) takes. It also names the tenant's database.
    pub id: TenantId,
    /// What the application keeps about the tenant, such as its name or its plan.
    pub data: Value,
    /// The domains that serve the tenant, oldest first.
    pub domains: Vec<String>,
    /// Whether the tenant is [down](crate::tenants::down) for maintenance.
    pub down: bool,
}

impl Tenant {
    /// Returns the value that [`data`](Self::data) holds under `key`, or `None` when it holds no
    /// such value or the value isn't a `T`.
    #[must_use]
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        T::deserialize(self.data.get(key)?).ok()
    }

    /// Returns the URL of `location` on the tenant's first domain, with the scheme and the port
    /// of `APP_URL`. `location` is a path, or a URL of the application, such as `route!` returns.
    /// Outside a request, the framework builds each URL from `APP_URL`, which no tenant serves.
    ///
    /// ```no_run
    /// # async fn example() -> laravel::Result<()> {
    /// let tenant = redhaven_tenantry::tenant().await?;
    /// let invoices = tenant.url("/invoices");
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// A domain without a dot is a subdomain of the host of `APP_URL`. It returns `None` when
    /// the tenant has no domain.
    #[must_use]
    pub fn url(&self, location: &str) -> Option<String> {
        let domain = self.domains.first()?;
        let app_url = &laravel::config().app.url;
        let (scheme, authority) = app_url.split_once("://").unwrap_or(("http", app_url));
        let authority = authority.split('/').next().unwrap_or_default();
        let (host, port) = match authority.rfind(':') {
            Some(colon) if !authority[colon..].contains(']') => authority.split_at(colon),
            _ => (authority, ""),
        };
        let subdomain_of = if domain.contains('.') { "" } else { host };
        let dot = if subdomain_of.is_empty() { "" } else { "." };

        let path = match location.split_once("://") {
            Some((_, rest)) => rest.find('/').map_or("", |start| &rest[start..]),
            None => location,
        };
        let slash = if path.is_empty() || path.starts_with('/') {
            ""
        } else {
            "/"
        };

        Some(format!(
            "{scheme}://{domain}{dot}{subdomain_of}{port}{slash}{path}"
        ))
    }
}

/// Work started to [run](crate::run) as the tenant with this ID. A listener runs as the tenant,
/// before the work. A listener that fails is reported, and the work still runs.
///
/// A `run` inside work that already runs as the same tenant dispatches no event. A tenant's
/// migrations run as the tenant, so a listener can run before the tenant's tables exist.
///
/// In [`migrate`](crate::migrate) and [`tenants::create`](crate::tenants::create), a listener
/// runs before the lock on the tenant's database, so it can migrate, create, or delete any
/// tenant. A listener of a create runs before the tenant has a row.
#[derive(Event)]
#[event(at_dispatch)]
pub struct TenantEntered {
    /// The ID of the tenant that the work runs as.
    pub id: TenantId,
}

/// Work that [ran](crate::run) as the tenant with this ID ended. A listener still runs as the
/// tenant. When the work panics or is dropped, such as a request that the client closes, the
/// listeners run in a task of their own.
#[derive(Event)]
#[event(at_dispatch)]
pub struct TenantLeft {
    /// The ID of the tenant that the work ran as.
    pub id: TenantId,
}

/// A tenant's ID: 1 to 63 lower case letters, digits, `-`, or `_`. It is text that can name a
/// database, so `007` and `7` are two tenants.
///
/// An ID has no upper case letter. MySQL and MariaDB compare text without case by default. So do
/// their database names on some systems, and the file systems of macOS and Windows. So no two
/// tenants differ only in case, and a tenant column that compares text without case still reads
/// only its tenant's rows.
///
/// Each function that takes a tenant's ID takes a `TenantId` or an integer. Text becomes a
/// `TenantId` with `parse`, which checks it once:
///
/// ```no_run
/// # use laravel::model::model;
/// # #[model]
/// # pub struct Note { pub id: i64 }
/// # async fn example() -> laravel::Result<()> {
/// use redhaven_tenantry::TenantId;
///
/// let acme: TenantId = "acme".parse()?;
/// let notes = redhaven_tenantry::run(acme, || Note::query().count()).await?;
/// let first = redhaven_tenantry::run(1, || Note::query().count()).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TenantId(Arc<str>);

impl TenantId {
    const MAX_LENGTH: usize = 63;

    /// Returns `text` as a tenant's ID.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidId`] when `text` isn't 1 to 63 lower case letters, digits, `-`, or
    /// `_`.
    pub fn new(text: &str) -> Result<Self, Error> {
        if Self::can_be(text) {
            Ok(Self(text.into()))
        } else {
            Err(Error::InvalidId)
        }
    }

    fn can_be(text: &str) -> bool {
        !text.is_empty() && text.len() <= Self::MAX_LENGTH && text.bytes().all(Self::can_hold)
    }

    fn can_hold(byte: u8) -> bool {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
    }

    /// Returns the ID as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn value<V: FromStr + 'static>(&self) -> Option<V> {
        let value = self.0.parse().ok()?;
        let integers = [
            TypeId::of::<i8>(),
            TypeId::of::<i16>(),
            TypeId::of::<i32>(),
            TypeId::of::<i64>(),
            TypeId::of::<i128>(),
            TypeId::of::<isize>(),
            TypeId::of::<u8>(),
            TypeId::of::<u16>(),
            TypeId::of::<u32>(),
            TypeId::of::<u64>(),
            TypeId::of::<u128>(),
            TypeId::of::<usize>(),
        ];
        let integer = integers.contains(&TypeId::of::<V>());
        let written_as_an_integer = self
            .0
            .parse::<i128>()
            .is_ok_and(|number| number.to_string() == *self.0);

        (!integer || written_as_an_integer).then_some(value)
    }

    pub(crate) fn is_a<V: FromStr + 'static>(&self) -> bool {
        self.value::<V>().is_some()
    }

    #[expect(
        clippy::disallowed_types,
        reason = "an ID has only lower case letters, digits, `-`, and `_`, so its literal needs no escape"
    )]
    fn literal(&self) -> db::Raw {
        use laravel::db::AssertSqlSafe;

        db::raw!(AssertSqlSafe(self.sql_literal()))
    }

    pub(crate) fn sql_literal(&self) -> String {
        format!("'{}'", self.0)
    }
}

impl fmt::Display for TenantId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl AsRef<str> for TenantId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl PartialEq<str> for TenantId {
    fn eq(&self, other: &str) -> bool {
        *self.0 == *other
    }
}

impl PartialEq<&str> for TenantId {
    fn eq(&self, other: &&str) -> bool {
        *self.0 == **other
    }
}

impl FromStr for TenantId {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        Self::new(text)
    }
}

impl TryFrom<&str> for TenantId {
    type Error = Error;

    fn try_from(text: &str) -> Result<Self, Error> {
        Self::new(text)
    }
}

impl TryFrom<String> for TenantId {
    type Error = Error;

    fn try_from(text: String) -> Result<Self, Error> {
        Self::new(&text)
    }
}

impl From<&Self> for TenantId {
    fn from(id: &Self) -> Self {
        id.clone()
    }
}

macro_rules! from_integers {
    ($($integer:ty),*) => {$(
        impl From<$integer> for TenantId {
            fn from(number: $integer) -> Self {
                Self(number.to_string().into())
            }
        }
    )*};
}

from_integers!(
    i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize
);

impl Serialize for TenantId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for TenantId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::new(&text).map_err(de::Error::custom)
    }
}

pub(crate) async fn within<T, F, W>(
    id: TenantId,
    row: Option<Arc<Tenant>>,
    generation: Option<Generation>,
    work: F,
) -> T
where
    F: FnOnce() -> W,
    W: IntoFuture<Output = T>,
{
    let connection = connection(&id);

    if let Some(Scope::Tenant(current, outer, outer_generation)) = Scope::current()
        && current == id
    {
        let scope = Scope::Tenant(id, row.or(outer), generation.or(outer_generation));
        return enter(scope, connection, work).await;
    }
    let scope = Scope::Tenant(id.clone(), row, generation);

    enter(scope, connection, || async move {
        let mut leaving = Leaving(Some(id.clone()));
        announce(TenantEntered { id }).await;
        let output = work().await;
        if let Some(id) = leaving.0.take() {
            announce(TenantLeft { id }).await;
        }
        output
    })
    .await
}

const A_TENANTS_CONNECTION_STARTS_WITH: &str = "tenant_";

pub(crate) fn connection(id: &TenantId) -> Option<String> {
    central_connection().map(|_| connection_of(id))
}

pub(crate) fn lost_its_database(connection: &str) -> Option<TenantId> {
    let Some(Scope::Tenant(id, ..)) = Scope::current() else {
        return None;
    };
    let central = central_connection()?;
    let on_central_by_default =
        connection == central && db::manager().default_connection_name() == central;

    on_central_by_default.then_some(id)
}

pub(crate) fn connection_of(id: &TenantId) -> String {
    format!("{A_TENANTS_CONNECTION_STARTS_WITH}{id}")
}

pub(crate) fn in_another_tenant(connection: &str) -> Option<(TenantId, TenantId)> {
    let of = connection.strip_prefix(A_TENANTS_CONNECTION_STARTS_WITH)?;
    let current = match Scope::current()? {
        Scope::Tenant(id, ..) if id != of => id,
        _ => return None,
    };

    Some((current, TenantId::new(of).ok()?))
}

pub(crate) fn is_a_tenants_connection(name: &str) -> bool {
    name.strip_prefix(A_TENANTS_CONNECTION_STARTS_WITH)
        .is_some_and(TenantId::can_be)
}

pub(crate) fn is_the_connection_of(id: &TenantId, connection: &str) -> bool {
    connection.strip_prefix(A_TENANTS_CONNECTION_STARTS_WITH) == Some(id.as_str())
}

pub(crate) fn central_connection() -> Option<String> {
    let config = laravel::config();
    config.get::<Tenancy>()?.database.as_ref()?;

    Some(config.database.default.clone())
}

struct Leaving(Option<TenantId>);

impl Drop for Leaving {
    #[expect(
        clippy::disallowed_methods,
        reason = "each task enters the tenant itself, through `enter`"
    )]
    fn drop(&mut self) {
        let in_the_application =
            Context::current().is_some() && tokio::runtime::Handle::try_current().is_ok();
        let (Some(id), Some(scope), true) = (self.0.take(), Scope::current(), in_the_application)
        else {
            return;
        };
        let connection = connection(&id);
        let left = move || enter(scope, connection, || announce(TenantLeft { id }));

        let a_graceful_shutdown_waits_for_it = {
            let left = left.clone();
            task::background(async move {
                left().await;
                Ok(())
            })
        };
        let the_shutdown_admits_no_more_background_work = a_graceful_shutdown_waits_for_it.is_err();
        if the_shutdown_admits_no_more_background_work {
            task::spawn(left());
        }
    }
}

async fn announce<E: Send + Sync + 'static>(event: E) {
    if Context::current().is_none() {
        return;
    }
    if let Err(error) = Box::pin(event::dispatch(event)).await {
        laravel::report(error);
    }
}

/// Runs `work` as no tenant, for work that spans tenants, such as a report across all of them.
///
/// Inside `work`, queries on [tenant tables](crate::TenantryServiceProvider::tenant_table) need no
/// tenant, [`scope`] doesn't filter, and the default connection is the application's own again.
///
/// Only work awaited inside `work` runs this way. A task spawned from `work` does not, so spawn
/// it with [`spawn`].
pub async fn central<T, F, W>(work: F) -> T
where
    F: FnOnce() -> W,
    W: IntoFuture<Output = T>,
{
    enter(Scope::Central, central_connection(), work).await
}

async fn enter<T, F, W>(scope: Scope, connection: Option<String>, work: F) -> T
where
    F: FnOnce() -> W,
    W: IntoFuture<Output = T>,
{
    let work = in_scope(scope, async move { work().await });

    match connection {
        Some(connection) => Box::pin(db::using_connection(connection, work)).await,
        None => Box::pin(work).await,
    }
}

fn in_scope<F: Future>(scope: Scope, work: F) -> impl Future<Output = F::Output> {
    let shared = match &scope {
        Scope::Tenant(id, ..) => Current::Tenant(Id::from(Arc::clone(&id.0))),
        Scope::Central => Current::Central,
    };

    SCOPE.scope(scope, redhaven_tenant_contract::enter(shared, work))
}

/// Spawns `work` as a task that runs as the same tenant, or in the same [`central`] work, as the
/// code that calls it. [`laravel::task::spawn`] alone keeps the database connection, but not the
/// tenant.
#[expect(
    clippy::disallowed_methods,
    reason = "this is the spawn that carries the tenant"
)]
pub fn spawn<F>(work: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match Scope::current() {
        Some(scope) => laravel::task::spawn(in_scope(scope, work)),
        None => laravel::task::spawn(work),
    }
}

/// Returns `name` as a key of the current tenant, such as
/// `tenant:acme:01jf3k5f0v8xg1m7c9q2r4t6yw:settings`, for a store that the tenants share: the
/// cache, a lock, or a rate limiter. The framework has no cache prefix for each tenant, so each
/// key needs this call.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// use laravel::cache;
/// use redhaven_tenantry::key;
///
/// let settings: Option<String> = cache::get(&key("settings")).await?;
/// # Ok(())
/// # }
/// ```
///
/// The key holds the tenant's ID and its generation: a ULID that
/// [`tenants::create`](crate::tenants::create) gives each tenant, in its row of `tenants` and in
/// its gate in `tenant_gates`. [`run`](crate::run) reads it from the gate. A new
/// tenant with the ID of a deleted tenant gets another generation, so it reads none of the old
/// tenant's values. Those values stay in the store until they expire, or until the store is
/// flushed. [`run`](crate::run) reads the generation once in each request, job, or command, so
/// `key` sends no query. Work keeps the generation that it read, so work of the old tenant that
/// runs on after the delete keeps the old keys.
///
/// Each gate has a generation: `migrate` gives a new one to each tenant that an earlier version
/// of Tenantry created without one. Work as an ID that has no gate gets keys without a
/// generation, such as `tenant:acme:settings`. A `run` that can't read the generation returns the
/// error, and its work doesn't run, so no work gets another key of its tenant.
///
/// Outside a tenant, it returns `name`. A tenant's key starts with `tenant:`, so keep that
/// prefix out of the names of the central application.
#[must_use]
pub fn key(name: impl AsRef<str>) -> String {
    let name = name.as_ref();
    match Scope::current() {
        Some(Scope::Tenant(id, _, Some(generation))) => format!("tenant:{id}:{generation}:{name}"),
        Some(Scope::Tenant(id, _, None)) => format!("tenant:{id}:{name}"),
        _ => name.to_owned(),
    }
}

/// Returns `path` in the directory of the current tenant, such as `tenants/acme/photos`, for a
/// disk that the tenants share. The framework has no disk root for each tenant, so each path
/// needs this call.
///
/// ```no_run
/// # async fn example(photo: laravel::http::UploadedFile) -> laravel::Result<()> {
/// let stored = photo.store(&redhaven_tenantry::path("photos")).await?;
/// # Ok(())
/// # }
/// ```
///
/// Outside a tenant, it returns `path`. [`tenants::delete`](crate::tenants::delete) deletes the
/// tenant's directory from each disk.
#[must_use]
pub fn path(path: impl AsRef<str>) -> String {
    let path = path.as_ref();
    match current() {
        Ok(id) => format!("{}/{}", directory(&id), path.trim_start_matches('/')),
        Err(_) => path.to_owned(),
    }
}

pub(crate) fn directory(id: &TenantId) -> String {
    format!("tenants/{id}")
}

/// Returns `name` as a broadcast channel of the current tenant, such as `tenants.acme.orders.5`.
/// One broadcast server carries the channels of every tenant, so each channel of a tenant needs
/// this call, or a `tenants.{tenant_id}.` prefix in the event's `broadcast` attribute.
///
/// ```no_run
/// # async fn example(export_id: i64) -> laravel::Result<()> {
/// use laravel::broadcast;
/// use redhaven_tenantry::channel;
/// use serde_json::json;
///
/// broadcast::private(channel(format!("exports.{export_id}")))
///     .send("export.progress", json!({ "percent": 75 }))
///     .await?;
/// # Ok(())
/// # }
/// ```
///
/// Register the channel as `tenants.{tenant}.exports.{export}`, and check the tenant with [`is`]
/// in its callback. Outside a tenant, it returns `name`.
#[must_use]
pub fn channel(name: impl AsRef<str>) -> String {
    match current() {
        Ok(id) => format!("tenants.{id}.{}", name.as_ref()),
        Err(_) => name.as_ref().to_owned(),
    }
}

/// Returns whether the current work runs as the tenant with the ID `tenant`. Use it to check a
/// tenant ID that the client sent, such as the `{tenant}` of a broadcast channel.
///
/// ```no_run
/// # use laravel::routing::Params;
/// async fn exports(Params((tenant, _export)): Params<(String, i64)>) -> bool {
///     redhaven_tenantry::is(&tenant)
/// }
/// ```
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "the public API takes a tenant ID by value, as `run` does"
)]
pub fn is(tenant: impl ToString) -> bool {
    current().is_ok_and(|id| id.as_str() == tenant.to_string())
}

/// Returns the ID of the tenant the current work [runs](crate::run) as.
///
/// ```no_run
/// # fn example() -> laravel::Result<()> {
/// let tenant: redhaven_tenantry::TenantId = redhaven_tenantry::id()?;
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns an error when no tenant is active, or when the ID isn't a `T`.
pub fn id<T: FromStr>() -> laravel::Result<T> {
    let id = current()?;

    id.as_str()
        .parse()
        .map_err(|_| Error::MismatchedId { id }.into())
}

pub(crate) fn value<V: FromStr + 'static>() -> laravel::Result<V> {
    let id = current()?;

    id.value().ok_or_else(|| Error::MismatchedId { id }.into())
}

pub(crate) fn current() -> Result<TenantId, Error> {
    match Scope::current() {
        Some(Scope::Tenant(id, ..)) => Ok(id),
        _ => Err(Error::NoTenant),
    }
}

/// Returns the condition that `column` holds the ID of the current tenant.
///
/// Pass it to `filter`, or to a relationship's `filter` option:
///
/// ```no_run
/// # use laravel::model::model;
/// # #[model]
/// # pub struct Project { pub id: i64, pub tenant_id: i64 }
/// # async fn example() -> laravel::Result<()> {
/// let projects = Project::query()
///     .filter(redhaven_tenantry::scope(Project::tenant_id))
///     .get()
///     .await?;
/// # Ok(())
/// # }
/// ```
///
/// The condition writes the tenant's ID into the SQL as text, such as `tenant_id = '7'`, and not
/// as a bound value. So the guard reads it, and stops the query in another tenant with
/// [`Error::OtherTenant`]. Each database compares the text with a text column as text, and turns
/// it into a number for an integer column.
///
/// On an integer column, an ID such as `07` becomes the number 7, so it matches the rows of the
/// tenant `7`. [`TenantModel::scope`](crate::TenantModel::scope) knows the column's type, and
/// matches no row for such an ID.
///
/// In [`central`] work, the condition matches every row. Outside both, it matches no row.
pub fn scope(column: impl IntoExpr) -> Condition {
    match Scope::current() {
        Some(Scope::Tenant(id, ..)) => rows_of(&id, column),
        Some(Scope::Central) => db::all(None::<Condition>),
        None => db::any(None::<Condition>),
    }
}

pub(crate) fn rows_of(id: &TenantId, column: impl IntoExpr) -> Condition {
    column.into_expr().eq(id.literal())
}

pub(crate) fn scope_of<V: FromStr + 'static>(column: impl IntoExpr) -> Condition {
    match current() {
        Ok(id) if id.value::<V>().is_none() => scope(column) & db::any(None::<Condition>),
        _ => scope(column),
    }
}
