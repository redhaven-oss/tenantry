//! Tenant keys: keys that start with the ID of their tenant, which the guard reads.

use std::any::TypeId;
use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use laravel::db::{self, Condition, Decode, Expr, IntoExpr, Nullable, Row, Value};
use laravel::model::{KeySource, ModelKey};
use laravel::url::RouteParam;
use serde::de::{self, Deserialize, Deserializer};
use serde::{Serialize, Serializer};

use crate::Error;
use crate::tenant::{self, TenantId};

/// A key that starts with the ID of its tenant, as `acme.01jf3k5f0v8xg1m7c9q2r4t6yw`: the tenant's
/// ID, a `.`, and a ULID in lower case.
///
/// A tenant model whose key is a `TenantKey` has a table with tenant keys:
///
/// ```no_run
/// use laravel::model::model;
/// use redhaven_tenantry::TenantKey;
///
/// #[redhaven_tenantry::tenant_model]
/// #[model]
/// pub struct Project {
///     pub id: TenantKey,
///     pub tenant_id: String,
///     pub name: String,
/// }
/// ```
///
/// The key writes itself into the SQL as text, as `id = 'acme.01jf…'`, and not as a bound value.
/// So the guard reads the tenant of each statement by key, such as a model's `find`, `save`,
/// `delete`, `refresh`, and `update_values`, and of each row that a create or an insert writes.
/// In tenant `acme`, a statement by a key of `acme` passes, and a statement by a key of another
/// tenant fails with [`Error::OtherTenant`](crate::Error::OtherTenant), before it reaches the
/// database.
///
/// A reference binds the key, as `find(&key)` does, so the guard can't read its tenant. On a table
/// with tenant keys, it stops such a statement with [`Error::Unscoped`](crate::Error::Unscoped),
/// unless the statement has the tenant condition. Pass the key itself, as `find(key)`.
///
/// A create in [`run`](crate::run) gets a new key of the tenant. Outside `run`, the create of a
/// tenant model fails with [`Error::NoTenant`](crate::Error::NoTenant), so a row that
/// [`central`](crate::central) inserts takes a key from [`TenantKey::of`].
///
/// Each way to make a key checks its text: [`FromStr`], [`TryFrom`], [`Deserialize`], and the read
/// of a row. Text that isn't a tenant's ID, a `.`, and 26 lower case letters and digits fails with
/// [`Error::InvalidKey`](crate::Error::InvalidKey). So a key holds no quote, and its text is safe
/// in SQL.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TenantKey {
    text: Arc<str>,
    tenant: TenantId,
}

impl TenantKey {
    /// The length of the longest key: a tenant's ID of 63 characters, the `.`, and 26 characters.
    /// Give the key column this length, as `table.string("id").length(TenantKey::MAX_LENGTH)`.
    pub const MAX_LENGTH: u32 = 90;

    const SEPARATOR: char = '.';

    const RANDOM_LENGTH: usize = 26;

    /// Returns a new key of the tenant `tenant`, for a row that work outside the tenant creates,
    /// such as a seeder in [`central`](crate::central).
    #[must_use]
    pub fn of(tenant: impl Into<TenantId>) -> Self {
        let tenant = tenant.into();
        let random = laravel::str::ulid().to_string().to_ascii_lowercase();
        let text = format!("{tenant}{}{random}", Self::SEPARATOR);
        Self {
            text: text.into(),
            tenant,
        }
    }

    /// Returns the ID of the key's tenant.
    #[must_use]
    pub fn tenant(&self) -> &TenantId {
        &self.tenant
    }

    /// Returns the key as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Returns the condition that the key column `key` starts with the row's tenant column
    /// `column` and a `.`, for the check of a table with tenant keys in a migration:
    ///
    /// ```no_run
    /// # async fn example(tx: &mut laravel::db::Transaction<'_>) -> laravel::Result<()> {
    /// use redhaven_tenantry::TenantKey;
    ///
    /// tx.schema()
    ///     .create("projects", |table| {
    ///         table.string("id").length(TenantKey::MAX_LENGTH).primary();
    ///         table.string("tenant_id").length(63);
    ///         table.string("name");
    ///         table.check("projects_tenant_key", TenantKey::check("id", "tenant_id"));
    ///     })
    ///     .await
    /// # }
    /// ```
    ///
    /// The database refuses a row whose key names another tenant, in [`central`](crate::central)
    /// and in SQL of your own too. The check is the same SQL on each database:
    ///
    /// ```sql
    /// substr(id, 1, length(concat(tenant_id, ''))) = concat(tenant_id, '')
    ///     and substr(id, length(concat(tenant_id, '')) + 1, 1) = '.'
    /// ```
    ///
    /// `concat` gives the tenant column as text, so the tenant column can be text or an integer.
    ///
    /// It compares a prefix, and not a `like` pattern, because `_` matches any character in a
    /// pattern and a tenant's ID can hold `_`.
    ///
    /// # Panics
    ///
    /// Panics when `key` or `column` isn't a name that SQL holds without quotes: a lower case
    /// letter or `_`, then lower case letters, digits, or `_`. A migration names its columns in
    /// code, so such a name is a mistake of that code.
    #[must_use]
    pub fn check(key: &str, column: &str) -> Condition {
        let names = [key, column];
        assert!(
            names.iter().all(|name| Self::needs_no_quotes(name)),
            "`TenantKey::check` takes the names of the key column and the tenant column, as \
             `TenantKey::check(\"id\", \"tenant_id\")`: lower case letters, digits, and `_`, so \
             that the check holds them without quotes on each database; it got {names:?}"
        );
        Self::prefix_check(key, column).into()
    }

    /// Returns the condition that the tenant keys `key` and `other` start with the same tenant,
    /// for the check of a [join table](crate::TenantTable::join) in a migration:
    ///
    /// ```no_run
    /// # async fn example(tx: &mut laravel::db::Transaction<'_>) -> laravel::Result<()> {
    /// use redhaven_tenantry::TenantKey;
    ///
    /// tx.schema()
    ///     .create("label_ticket", |table| {
    ///         table.string("label_id").length(TenantKey::MAX_LENGTH);
    ///         table.string("ticket_id").length(TenantKey::MAX_LENGTH);
    ///         table.check(
    ///             "label_ticket_tenant_key",
    ///             TenantKey::same_tenant("label_id", "ticket_id"),
    ///         );
    ///     })
    ///     .await
    /// # }
    /// ```
    ///
    /// The database refuses a row that links the rows of two tenants, in
    /// [`central`](crate::central) and in SQL of your own too. The check is the same SQL on each
    /// database. A key ends with 26 characters, so the rest of it is its tenant and the `.`:
    ///
    /// ```sql
    /// substr(label_id, 1, length(label_id) - 26) = substr(ticket_id, 1, length(ticket_id) - 26)
    /// ```
    ///
    /// # Panics
    ///
    /// Panics when `key` or `other` isn't a name that SQL holds without quotes, as
    /// [`check`](Self::check) does.
    #[must_use]
    pub fn same_tenant(key: &str, other: &str) -> Condition {
        let names = [key, other];
        assert!(
            names.iter().all(|name| Self::needs_no_quotes(name)),
            "`TenantKey::same_tenant` takes the names of two key columns, as \
             `TenantKey::same_tenant(\"label_id\", \"ticket_id\")`: lower case letters, digits, \
             and `_`, so that the check holds them without quotes on each database; it got \
             {names:?}"
        );
        Self::tenant_check(key, other).into()
    }

    fn needs_no_quotes(name: &str) -> bool {
        let mut bytes = name.bytes();
        bytes
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first == b'_')
            && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    }

    #[expect(
        clippy::disallowed_types,
        reason = "the check holds the names of two columns, which `check` allows only without \
                  quotes, and no value"
    )]
    fn prefix_check(key: &str, column: &str) -> db::Raw {
        use laravel::db::AssertSqlSafe;

        let separator = Self::SEPARATOR;
        let tenant = format!("concat({column}, '')");
        db::raw!(AssertSqlSafe(format!(
            "substr({key}, 1, length({tenant})) = {tenant} and \
             substr({key}, length({tenant}) + 1, 1) = '{separator}'"
        )))
    }

    #[expect(
        clippy::disallowed_types,
        reason = "the check holds the names of two columns, which `same_tenant` allows only \
                  without quotes, and no value"
    )]
    fn tenant_check(key: &str, other: &str) -> db::Raw {
        use laravel::db::AssertSqlSafe;

        let random = Self::RANDOM_LENGTH;
        let tenant = |key: &str| format!("substr({key}, 1, length({key}) - {random})");
        db::raw!(AssertSqlSafe(format!(
            "{} = {}",
            tenant(key),
            tenant(other)
        )))
    }

    fn parse(text: &str) -> Result<Self, Error> {
        let (tenant, random) = text.split_once(Self::SEPARATOR).ok_or(Error::InvalidKey)?;
        let tenant = TenantId::new(tenant).map_err(|_| Error::InvalidKey)?;
        if !Self::can_be_random(random) {
            return Err(Error::InvalidKey);
        }
        Ok(Self {
            text: text.into(),
            tenant,
        })
    }

    fn can_be_random(text: &str) -> bool {
        text.len() == Self::RANDOM_LENGTH
            && text
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
    }

    #[expect(
        clippy::disallowed_types,
        reason = "a key has only lower case letters, digits, `-`, `_`, and `.`, so its literal \
                  needs no escape"
    )]
    fn literal(&self) -> db::Raw {
        use laravel::db::AssertSqlSafe;

        db::raw!(AssertSqlSafe(format!("'{}'", self.text)))
    }
}

pub(crate) fn is_a_tenant_key<K: 'static>() -> bool {
    TypeId::of::<K>() == TypeId::of::<TenantKey>()
}

impl fmt::Display for TenantKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.text.fmt(formatter)
    }
}

impl AsRef<str> for TenantKey {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

impl FromStr for TenantKey {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        Self::parse(text)
    }
}

impl TryFrom<&str> for TenantKey {
    type Error = Error;

    fn try_from(text: &str) -> Result<Self, Error> {
        Self::parse(text)
    }
}

impl TryFrom<String> for TenantKey {
    type Error = Error;

    fn try_from(text: String) -> Result<Self, Error> {
        Self::parse(&text)
    }
}

impl Serialize for TenantKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.text)
    }
}

impl<'de> Deserialize<'de> for TenantKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(de::Error::custom)
    }
}

impl Decode for TenantKey {
    fn decode(row: &Row, index: usize) -> laravel::Result<Self> {
        Ok(Self::parse(&String::decode(row, index)?)?)
    }
}

/// Writes the key into the SQL as text, as `'acme.01jf…'`, so that the guard reads its tenant.
impl IntoExpr for TenantKey {
    fn into_expr(self) -> Expr {
        self.literal().into_expr()
    }
}

/// Binds the key, as a model's columns bind their values in an insert or an update. The guard
/// can't read the tenant of a bound key.
impl<'a> From<&'a TenantKey> for Value<'a> {
    fn from(key: &'a TenantKey) -> Self {
        Self::Text(Some(Cow::Borrowed(key.as_str())))
    }
}

impl Nullable for TenantKey {
    fn null() -> Value<'static> {
        String::null()
    }
}

/// A create in [`run`](crate::run) gets a new key of the tenant. Outside `run`, the row must hold
/// a key, as one from [`TenantKey::of`].
impl ModelKey for TenantKey {
    fn source() -> KeySource<Self> {
        match tenant::current() {
            Ok(id) => KeySource::Generated(Self::of(id)),
            Err(_) => KeySource::Input,
        }
    }
}

impl RouteParam for TenantKey {
    fn to_route_param(&self) -> String {
        self.text.to_string()
    }
}
