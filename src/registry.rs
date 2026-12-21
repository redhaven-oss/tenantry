//! The tenants that the application knows, and the domains that serve them. Both live in the
//! application's own database, in the `tenants` and `domains` tables. [`run`] runs work as one of
//! these tenants.

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use laravel::config::app::Environment;
use laravel::db::{self, Condition, Connection, DatabaseError, Driver, ErrorKind, col, values};
use laravel::event::Event;
use laravel::queue::{Next, middleware};
use laravel::{storage, str};
use redhaven_tenant_contract::{Current, Id, Listing, Reach, Reaching, Work};
use serde_json::Value;

use crate::guard::TenantTable;
use crate::host::{self, Host};
use crate::tables::{self, Entry, Live, Seen};
use crate::tenant::{self, Generation, Scope, Tenant};
use crate::{Error, Tenancy, TenantId, central, database};

/// A tenant was [created](create). Its database exists and is migrated.
#[derive(Event)]
pub struct TenantCreated {
    /// The new tenant.
    pub tenant: Tenant,
}

/// A tenant's data or domains changed, through [`update`], [`add_domain`], or [`remove_domain`].
#[derive(Event)]
pub struct TenantUpdated {
    /// The tenant after the change.
    pub tenant: Tenant,
}

/// A tenant was [deleted](delete), with its database, its files, and its rows in the tenant
/// tables.
#[derive(Event)]
pub struct TenantDeleted {
    /// The tenant before the delete.
    pub tenant: Tenant,
}

/// Returns the tenant that the current work [runs](crate::run) as.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// let tenant = redhaven_tenantry::tenant().await?;
/// let name: Option<String> = tenant.get("name");
/// # Ok(())
/// # }
/// ```
///
/// A request that Tenantry identified already has its tenant. Other work reads the tenant from
/// the database once.
///
/// # Errors
///
/// Returns an error when no tenant is active, or when the tenant isn't in the `tenants` table.
pub async fn tenant() -> laravel::Result<Tenant> {
    match Scope::current() {
        Some(Scope::Tenant(_, Some(tenant), _)) => Ok(Tenant::clone(&tenant)),
        Some(Scope::Tenant(id, None, _)) => laravel::once_for(id, known).await,
        _ => Err(Error::NoTenant.into()),
    }
}

pub(crate) async fn known(id: TenantId) -> laravel::Result<Tenant> {
    match find(&id).await? {
        Some(tenant) => Ok(tenant),
        None => Err(Error::UnknownTenant { id }.into()),
    }
}

/// Returns every tenant, in the order of their IDs.
///
/// # Errors
///
/// Returns an error when the query fails.
pub async fn all() -> laravel::Result<Vec<Tenant>> {
    load(None).await
}

/// Returns the tenant with the ID `id`.
///
/// # Errors
///
/// Returns an error when the query fails.
pub async fn find(id: impl Into<TenantId>) -> laravel::Result<Option<Tenant>> {
    let id = id.into();
    Ok(load(Some(col("tenants.id").eq(id.as_str()))).await?.pop())
}

/// Returns the tenant with the ID `id`.
///
/// # Errors
///
/// Returns an error with the status 404 when no tenant has the ID, or an error when the query
/// fails.
pub async fn find_or_fail(id: impl Into<TenantId>) -> laravel::Result<Tenant> {
    known(id.into()).await
}

/// Returns the tenant whose [`domains`](Tenant::domains) hold `domain`. With
/// [`by::subdomain`](crate::by::subdomain), a tenant's domain is the label, such as `acme`.
///
/// # Errors
///
/// Returns an error when the query fails.
pub async fn for_domain(domain: &str) -> laravel::Result<Option<Tenant>> {
    for_host(&Host::of_request(domain)).await
}

pub(crate) async fn for_host(host: &Host) -> laravel::Result<Option<Tenant>> {
    let served = db::table("domains")
        .select(["tenant_id"])
        .filter(col("domain").eq(host.as_str()));

    Ok(load(Some(col("tenants.id").is_in(served))).await?.pop())
}

#[derive(db::FromRow)]
struct Row {
    id: String,
    #[db(json)]
    data: Value,
    down: bool,
    domain: Option<String>,
}

async fn load(filter: Option<Condition>) -> laravel::Result<Vec<Tenant>> {
    let rows = central(|| {
        db::table("tenants")
            .left_join("domains", col("domains.tenant_id").eq(col("tenants.id")))
            .select([
                "tenants.id",
                "tenants.data",
                "tenants.down",
                "domains.domain",
            ])
            .filter(db::all(filter))
            .order_by("tenants.id")
            .order_by("domains.id")
            .get::<Row>()
    })
    .await?;

    let mut tenants: Vec<Tenant> = Vec::new();
    for row in rows {
        if tenants.last().is_none_or(|tenant| tenant.id != *row.id) {
            tenants.push(Tenant {
                id: TenantId::new(&row.id).map_err(|error| laravel::Error::new(500, error))?,
                data: row.data,
                domains: Vec::new(),
                down: row.down,
            });
        }
        if let (Some(tenant), Some(domain)) = (tenants.last_mut(), row.domain) {
            tenant.domains.push(domain);
        }
    }

    Ok(tenants)
}

/// Creates a tenant: its row, its domains, and its migrated database.
///
/// The tenant gets a new UUID as its ID. [`Create::id`] gives it an ID that you choose. It also
/// gets a generation of its own, which [`key`](crate::key) puts in each key.
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// use redhaven_tenantry::tenants;
/// use serde_json::json;
///
/// let acme = tenants::create()
///     .domain("acme.example.com")
///     .data(json!({ "name": "Acme" }))
///     .await?;
/// # Ok(())
/// # }
/// ```
///
/// Awaiting it dispatches [`TenantCreated`]. It returns an error when the ID can't be a tenant
/// ID, when the tenant or one of its domains exists, when a domain is a central domain or isn't
/// a host name, or when the database can't be built.
///
/// The database is built first, and the tenant's rows are written last. So a create that fails,
/// or that ends before its end, keeps no tenant, and no other work sees a tenant without its
/// tables. A create that fails also drops the database that it made, when the ID is a new UUID. Until then, the work that builds the tenant reads it with [`tenant`](crate::tenant()).
///
/// It also returns the error of a listener that fails. The tenant is kept then, because its
/// database exists.
pub fn create() -> Create {
    Create {
        id: None,
        domains: Vec::new(),
        data: Value::Object(serde_json::Map::new()),
    }
}

/// A tenant to create. See [`create`].
#[must_use = "a tenant is created when you await it"]
pub struct Create {
    id: Option<TenantId>,
    domains: Vec<String>,
    data: Value,
}

impl Create {
    /// Gives the tenant the ID `id` in place of a new UUID, such as the key of a team that the
    /// application already has.
    ///
    /// No other tenant has a new UUID, before or after. An ID that you choose can be the ID of a
    /// tenant that you deleted. The new tenant then gets what stays of the old one under that ID
    /// and outside [`key`](crate::key), such as its sessions in a shared store. Its keys hold
    /// another generation, so it reads none of the old tenant's values in a shared cache store.
    pub fn id(mut self, id: impl Into<TenantId>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Adds a domain that serves the tenant.
    pub fn domain(mut self, domain: impl AsRef<str>) -> Self {
        self.domains.push(domain.as_ref().to_owned());
        self
    }

    /// Sets what the application keeps about the tenant.
    pub fn data(mut self, data: Value) -> Self {
        self.data = data;
        self
    }

    async fn run(self) -> laravel::Result<Tenant> {
        let generated = self.id.is_none();
        let id = match self.id {
            Some(id) => id,
            None => TenantId::new(&str::uuid().to_string())?,
        };
        let domains = self
            .domains
            .iter()
            .map(|domain| served(domain).map(String::from));
        let tenant = Tenant {
            id: id.clone(),
            data: self.data,
            domains: domains.collect::<Result<_, _>>()?,
            down: false,
        };
        let generation = Generation::from(str::ulid().to_string().to_ascii_lowercase());

        match tenant::connection(&id) {
            Some(connection) => {
                let built = build(&tenant, &generation, connection, generated);
                database::one_at_a_time(built).await?;
            }
            None => write(&tenant, &generation).await?,
        }
        STALE_READS.fetch_add(1, Ordering::SeqCst);
        TenantCreated {
            tenant: tenant.clone(),
        }
        .dispatch()
        .await?;

        Ok(tenant)
    }
}

impl IntoFuture for Create {
    type Output = laravel::Result<Tenant>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.run())
    }
}

tokio::task_local! {
    /// The tenant whose database [`create`] builds. Its row comes after the build.
    static BUILDING: TenantId;
}

async fn build(
    tenant: &Tenant,
    generation: &Generation,
    connection: String,
    a_new_uuid: bool,
) -> laravel::Result<()> {
    let unlocked = database::Unlocked::here()?;
    central(|| free(tenant)).await?;
    let mut unbuilt = Unbuilt(Some(connection));
    let prepared = BUILDING.scope(
        tenant.id.clone(),
        database::prepare(tenant, Some(Arc::clone(generation)), async { Ok(()) }),
    );
    let built = match prepared.await {
        Ok(_) => write(tenant, generation).await,
        Err(error) => Err(error),
    };
    let exists =
        |error: &laravel::Error| matches!(error.downcast_ref(), Some(Error::TenantExists { .. }));
    match &built {
        Err(error) if !exists(error) => {
            let dropped =
                central(|| database::destroy(unlocked, tenant, async { Ok(()) }, async { Ok(()) }));
            if a_new_uuid && let Err(error) = dropped.await {
                laravel::report(error);
            }
        }
        _ => unbuilt.0 = None,
    }

    built
}

struct Unbuilt(Option<String>);

impl Drop for Unbuilt {
    fn drop(&mut self) {
        if let Some(connection) = &self.0 {
            db::manager().remove_connection(connection);
        }
    }
}

async fn write(tenant: &Tenant, generation: &str) -> laravel::Result<()> {
    let written = central(|| {
        db::transaction(async |_| {
            let row =
                values! { id: tenant.id.as_str(), data: &tenant.data, generation: generation };
            db::table("tenants").insert(row).await?;
            let gate = values! { id: tenant.id.as_str(), generation: generation };
            db::table("tenant_gates").insert(gate).await?;
            let domains = tenant.domains.iter();
            let domains: Vec<_> = domains
                .map(|domain| values! { domain: domain, tenant_id: tenant.id.as_str() })
                .collect();
            if !domains.is_empty() {
                db::table("domains").insert(domains).await?;
            }
            Ok(())
        })
    })
    .await;

    if written.is_err() {
        central(|| free(tenant)).await?;
    }
    written
}

async fn free(tenant: &Tenant) -> laravel::Result<()> {
    if db::table("tenants")
        .filter(col("id").eq(tenant.id.as_str()))
        .exists()
        .await?
    {
        return Err(Error::TenantExists {
            id: tenant.id.clone(),
        }
        .into());
    }
    let taken: Option<String> = db::table("domains")
        .filter(col("domain").is_in(tenant.domains.clone()))
        .value("domain")
        .await?;
    if let Some(domain) = taken {
        return Err(Error::DomainTaken { domain }.into());
    }

    Ok(())
}

#[derive(Clone)]
pub(crate) struct TenantRows {
    table: String,
    column: String,
    join_keys: Vec<String>,
    connection: Option<&'static str>,
    takes: Option<fn(&TenantId) -> bool>,
    locked_first: bool,
}

impl TenantRows {
    pub(crate) fn of(
        table: &TenantTable,
        connection: Option<&'static str>,
        takes: Option<fn(&TenantId) -> bool>,
    ) -> Self {
        Self {
            table: table.name().to_owned(),
            column: table.tenant_column().to_owned(),
            join_keys: table.join_keys().to_vec(),
            connection,
            takes,
            locked_first: false,
        }
    }

    pub(crate) fn with_the_tables_of_packages(named: Vec<Self>) -> Vec<Self> {
        let marked: Vec<&str> = redhaven_tenant_contract::tenant_tables()
            .filter(|table| table.is_locked_first())
            .map(redhaven_tenant_contract::TenantTable::table)
            .collect();
        let mut packages: Vec<(&str, &str)> = redhaven_tenant_contract::tenant_tables()
            .map(|table| (table.table(), table.column()))
            .filter(|(table, _)| !named.iter().any(|row| row.table == *table))
            .collect();
        packages.sort_unstable();
        packages.dedup();
        let deleted_after_the_tables_of_the_application =
            packages.into_iter().rev().map(|(table, column)| Self {
                table: table.to_owned(),
                column: column.to_owned(),
                join_keys: Vec::new(),
                connection: None,
                takes: None,
                locked_first: false,
            });

        let mut rows: Vec<Self> = deleted_after_the_tables_of_the_application
            .chain(named)
            .collect();
        for row in &mut rows {
            row.locked_first = marked.contains(&row.table.as_str());
        }
        rows
    }
}

impl TenantRows {
    fn rows_of(&self, id: &TenantId) -> Condition {
        if self.join_keys.is_empty() {
            return tenant::rows_of(id, col(&self.column));
        }
        let prefix = format!("{id}.");
        let keys = self.join_keys.iter();
        db::any(keys.map(|key| col(key.as_str()).starts_with(&prefix)))
    }
}

fn own_tables(marked: impl Fn(&TenantRows) -> bool) -> (Vec<TenantRows>, Vec<TenantRows>) {
    let config = laravel::config();
    let tables = config
        .get::<Tenancy>()
        .map_or(&[][..], |tenancy| &tenancy.rows);
    let named_last_refers_to_the_ones_before = tables.iter().rev().cloned();

    named_last_refers_to_the_ones_before.partition(|table| table.locked_first || marked(table))
}

fn own_tables_by_mark(seen: &Seen, application: &str) -> (Vec<TenantRows>, Vec<TenantRows>) {
    own_tables(|table| seen.marks(connection_in_the_list(table, application), &table.table))
}

fn connection_in_the_list<'a>(table: &'a TenantRows, application: &str) -> &'a str {
    match table.connection {
        Some(name) if name != application => name,
        _ => "",
    }
}

pub(crate) fn entries() -> Vec<Entry> {
    let config = laravel::config();
    let application = config.database.default.as_str();
    let mut entries = Vec::new();
    let (marked, other) = own_tables(|_| false);
    for table in marked.iter().chain(&other) {
        let connection = connection_in_the_list(table, application);
        let entry = |column: &str, prefix: bool| Entry {
            connection: connection.to_owned(),
            table: table.table.clone(),
            column: column.to_owned(),
            prefix,
            locked_first: table.locked_first,
        };
        if table.join_keys.is_empty() {
            entries.push(entry(&table.column, false));
        }
        for key in &table.join_keys {
            entries.push(entry(key, true));
        }
    }

    entries
}

async fn delete_rows(
    central: &Connection,
    application: &str,
    id: &TenantId,
    (listed, tables): (&[Live], &[TenantRows]),
) -> laravel::Result<()> {
    for listed in listed {
        delete_listed(central, listed, id).await?;
    }
    for table in tables {
        delete_table(central, application, id, table).await?;
    }

    Ok(())
}

async fn delete_table(
    central: &Connection,
    application: &str,
    id: &TenantId,
    table: &TenantRows,
) -> laravel::Result<()> {
    let connection = match table.connection {
        Some(name) if name != application => db::connection(name)?,
        _ => central.clone(),
    };
    let columns = connection.schema().columns(table.table.as_str()).await?;
    let in_the_tenants_database_alone = columns.is_empty();
    if in_the_tenants_database_alone {
        return Ok(());
    }
    let joined = !table.join_keys.is_empty();
    let column = columns.iter().find(|column| column.name == table.column);
    let takes = if let Some(takes) = table.takes {
        takes(id)
    } else {
        let driver = connection.driver();
        joined || column.is_none_or(|column| tables::takes(driver, &column.type_name, id))
    };
    if takes && joined {
        let rows = connection.table(table.table.as_str());
        rows.filter(table.rows_of(id)).delete().await?;
    } else if takes {
        delete_by_the_tenant_column(&connection, &table.table, &table.column, id).await?;
    }

    Ok(())
}

async fn delete_listed(central: &Connection, listed: &Live, id: &TenantId) -> laravel::Result<()> {
    let entry = &listed.entry;
    let connection = match entry.connection.as_str() {
        "" => central.clone(),
        name => db::connection(name)?,
    };
    if !listed.takes(connection.driver(), id) {
        return Ok(());
    }
    if entry.prefix {
        let rows = connection.table(entry.table.as_str());
        let by_the_prefix = col(entry.column.as_str()).starts_with(format!("{id}."));
        return rows.filter(by_the_prefix).delete().await.map(drop);
    }

    delete_by_the_tenant_column(&connection, &entry.table, &entry.column, id).await
}

enum Doomed {
    Own(TenantRows),
    Listed(Live),
}

async fn in_passes(
    central: &Connection,
    application: &str,
    id: &TenantId,
    mut pending: Vec<Doomed>,
) -> laravel::Result<(Vec<Doomed>, Option<laravel::Error>)> {
    let mut last = None;
    loop {
        let mut refused = Vec::new();
        let tables = pending.len();
        for doomed in pending {
            let deleted = central
                .transaction(async |_| match &doomed {
                    Doomed::Own(table) => delete_table(central, application, id, table).await,
                    Doomed::Listed(listed) => delete_listed(central, listed, id).await,
                })
                .await;
            match deleted {
                Err(error) if is_a_foreign_key_error(&error) => {
                    refused.push(doomed);
                    last = Some(error);
                }
                deleted => deleted?,
            }
        }
        if refused.is_empty() || refused.len() == tables {
            return Ok((refused, last));
        }
        pending = refused;
    }
}

fn is_a_foreign_key_error(error: &laravel::Error) -> bool {
    let server = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error);

    server.is_some_and(|server| server.kind == ErrorKind::ForeignKeyViolation)
}

async fn delete_by_the_tenant_column(
    connection: &Connection,
    table: &str,
    column: &str,
    id: &TenantId,
) -> laravel::Result<()> {
    let rows_of_the_tenant = || {
        let rows = connection
            .table(table)
            .filter(tenant::rows_of(id, col(column)));
        async move { rows.delete().await.map(drop) }
    };
    let Some(index) = index_from(connection, table, column).await? else {
        return rows_of_the_tenant().await;
    };
    let in_the_index_alone = format!(
        "delete tenant_rows from {} as tenant_rows force index ({}) where tenant_rows.{} = {}",
        quoted(table),
        quoted(&index),
        quoted(column),
        id.sql_literal(),
    );

    match database::statement(connection, in_the_index_alone).await {
        Err(error) if the_index_is_gone(&error) => rows_of_the_tenant().await,
        deleted => deleted,
    }
}

fn the_index_is_gone(error: &laravel::Error) -> bool {
    let key_does_not_exist = 1176;
    let server = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error);

    server.is_some_and(|server| server.mysql_errno == Some(key_does_not_exist))
}

const INDEXES_BY_THEIR_FIRST_COLUMN: &str = "select * from information_schema.statistics where \
    table_schema = coalesce(?, database()) and table_name = ? and seq_in_index = 1 order by \
    index_name";

async fn index_from(
    connection: &Connection,
    table: &str,
    column: &str,
) -> laravel::Result<Option<String>> {
    let mysql = matches!(connection.driver(), Driver::MySql | Driver::MariaDb);
    if !mysql || !plain(table) || !plain(column) {
        return Ok(None);
    }
    let (schema, name) = match table.split_once('.') {
        Some((schema, name)) => (Some(schema.to_owned()), name),
        None => (None, table),
    };
    let indexes = connection
        .query(INDEXES_BY_THEIR_FIRST_COLUMN)
        .bind(schema)
        .bind(name.to_owned())
        .select()
        .await?;
    let mut usable = Vec::new();
    for index in &indexes {
        usable.extend(reads_the_values_of(index, column)?);
    }
    let primary = usable.iter().position(|name| name == "PRIMARY");

    Ok(match primary {
        Some(primary) => Some(usable.swap_remove(primary)),
        None => usable.into_iter().next(),
    })
}

fn reads_the_values_of(index: &db::Row, column: &str) -> laravel::Result<Option<String>> {
    let names = index.column_names();
    let field = |name: &str| names.iter().position(|it| it.eq_ignore_ascii_case(name));
    let text = |name: &str| match field(name) {
        Some(at) => index.try_get::<Option<String>>(at),
        None => Ok(None),
    };
    let prefix = match field("sub_part") {
        Some(at) => index.try_get::<Option<i64>>(at)?,
        None => None,
    };
    let name = text("index_name")?.unwrap_or_default();
    let first = text("column_name")?;
    let kind = text("index_type")?;
    let usable = !name.contains('.')
        && plain(&name)
        && first.is_some_and(|first| first.eq_ignore_ascii_case(column))
        && kind.is_some_and(|kind| kind == "BTREE" || kind == "HASH")
        && prefix.is_none()
        && text("is_visible")?.is_none_or(|visible| visible == "YES")
        && text("ignored")?.is_none_or(|ignored| ignored == "NO");

    Ok(usable.then_some(name))
}

fn plain(name: &str) -> bool {
    let part = |part: &str| part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');

    name.split('.').count() <= 2 && name.split('.').all(part)
}

fn quoted(plain: &str) -> String {
    let parts: Vec<String> = plain.split('.').map(|part| format!("`{part}`")).collect();

    parts.join(".")
}

const AT_READ_COMMITTED_UNLESS_THE_BINARY_LOG_TAKES_STATEMENTS: &str = "SET \
    @tenantry_isolation = IF(@@SESSION.sql_log_bin AND @@GLOBAL.log_bin AND \
    @@SESSION.binlog_format = 'STATEMENT', 'DO 0', 'SET SESSION TRANSACTION ISOLATION LEVEL READ \
    COMMITTED'); PREPARE tenantry_isolation FROM @tenantry_isolation; EXECUTE tenantry_isolation; \
    DEALLOCATE PREPARE tenantry_isolation; SET @tenantry_isolation = NULL";

fn of_its_own_at_read_committed(application: &Connection) -> laravel::Result<Option<Connection>> {
    if !matches!(application.driver(), Driver::MySql | Driver::MariaDb) {
        return Ok(None);
    }
    let mut config = application.configuration().clone();
    config.read = None;
    config.max_connections = 1;
    let read_committed =
        config.initialize(AT_READ_COMMITTED_UNLESS_THE_BINARY_LOG_TAKES_STATEMENTS);

    db::manager().connect(read_committed).map(Some)
}

const ATTEMPTS: u32 = 3;

fn a_second_run_can_cure(error: &laravel::Error) -> bool {
    let server = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error);
    let undone_by_other_work = [
        ErrorKind::Deadlock,
        ErrorKind::SerializationFailure,
        ErrorKind::ForeignKeyViolation,
        ErrorKind::Busy,
    ];
    let record_has_changed_since_last_read = 1020;

    server.is_some_and(|server| {
        undone_by_other_work.contains(&server.kind)
            || server.mysql_errno == Some(record_has_changed_since_last_read)
    })
}

fn joins_a_transaction(application: &Connection) -> bool {
    let a_test_keeps_the_connection_in_its_transaction =
        laravel::config().app.env == Environment::Testing;

    application.in_transaction() || a_test_keeps_the_connection_in_its_transaction
}

async fn refuses_or_joins(id: &TenantId) -> laravel::Result<bool> {
    let application = db::default_connection()?;
    let gate_and_row = match application.driver() {
        Driver::Postgres => GATE_AND_ROW_ON_POSTGRES,
        _ => GATE_AND_ROW,
    };
    let read = application
        .query(gate_and_row)
        .bind(id.as_str())
        .bind(id.as_str());
    let (gate, row): (i64, i64) = match read.use_write_connection().select_one().await? {
        Some(read) => (read.try_get(0)?, read.try_get(1)?),
        None => (0, 0),
    };
    if gate == 0 && row > 0 {
        return Err(Error::NoGate { id: id.clone() }.into());
    }
    let joins = joins_a_transaction(&application);
    if application.driver() != Driver::Postgres || !joins {
        return Ok(joins);
    }
    let level = application.query("SELECT current_setting('transaction_isolation')");
    let level = level.scalar::<String>().await?.unwrap_or_default();
    if level == "read committed" {
        return Ok(joins);
    }

    Err(Error::DeleteNeedsReadCommitted {
        id: id.clone(),
        level: level.to_ascii_uppercase(),
    }
    .into())
}

const GATE_AND_ROW: &str = "SELECT (SELECT COUNT(*) FROM tenant_gates WHERE id = ?), (SELECT \
    COUNT(*) FROM tenants WHERE id = ?)";

const GATE_AND_ROW_ON_POSTGRES: &str = "SELECT (SELECT COUNT(*) FROM tenant_gates WHERE id = $1), \
    (SELECT COUNT(*) FROM tenants WHERE id = $2)";

const EXCLUDES_EACH_HOLD_AND_EACH_DELETE_OF_THE_TENANT: &str =
    "SELECT pg_advisory_xact_lock(hashtextextended($1, 1936028277))";

async fn again_while_sqlite_is_busy<W>(work: impl Fn() -> W) -> laravel::Result<()>
where
    W: Future<Output = laravel::Result<()>>,
{
    let mut attempt = 1;
    loop {
        match work().await {
            Err(error) if attempt < ATTEMPTS && is_busy(&error) => attempt += 1,
            done => return done,
        }
    }
}

fn is_busy(error: &laravel::Error) -> bool {
    let server = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error);

    server.is_some_and(|server| server.kind == ErrorKind::Busy)
}

async fn remove(id: &TenantId, release: &[Entry], seen: Seen) -> laravel::Result<bool> {
    let application = db::default_connection()?;
    let joins_a_transaction = joins_a_transaction(&application);
    let (own, attempts) = if joins_a_transaction {
        (None, 1)
    } else {
        (of_its_own_at_read_committed(&application)?, ATTEMPTS)
    };
    let connection = own.clone().unwrap_or_else(|| application.clone());
    let postgres = connection.driver() == Driver::Postgres;
    let mut attempt = 1;
    let mut first = Some(seen);
    let removed = loop {
        let seen = match first.take() {
            Some(seen) => Ok(seen),
            None => tables::seen(release, id).await,
        };
        let Ok(seen) = seen else {
            break seen.map(|_| None);
        };
        let removed = connection
            .transaction(async |_| {
                let of_the_tenant =
                    |table| connection.table(table).filter(col("id").eq(id.as_str()));
                if postgres && !joins_a_transaction {
                    let level = "SET TRANSACTION ISOLATION LEVEL READ COMMITTED";
                    connection.query(level).statement().await?;
                }
                if postgres {
                    let lock = connection.query(EXCLUDES_EACH_HOLD_AND_EACH_DELETE_OF_THE_TENANT);
                    lock.bind(id.as_str()).statement().await?;
                }
                let gate = of_the_tenant("tenant_gates").select(["generation"]);
                let Some(gate) = gate.lock_for_update().get::<Gate>().await?.pop() else {
                    if of_the_tenant("tenants").exists().await? {
                        return Err(Error::NoGate { id: id.clone() }.into());
                    }
                    return Ok(None);
                };
                let (marked, other) = seen.split();
                let (own_marked, own_other) = own_tables_by_mark(&seen, application.name());
                let first = (&marked[..], &own_marked[..]);
                delete_rows(&connection, application.name(), id, first).await?;
                if joins_a_transaction {
                    of_the_tenant("tenants")
                        .update(values! { down: true })
                        .await?;
                }
                let row = of_the_tenant("tenants").lock_for_update();
                row.value::<String>("id").await?;
                let mut pending = Vec::new();
                if seen.has_a_live_entry() {
                    let listed = other.into_iter().map(Doomed::Listed);
                    let own = own_other.into_iter().map(Doomed::Own);
                    let doomed = listed.chain(own).collect();
                    (pending, _) = in_passes(&connection, application.name(), id, doomed).await?;
                } else {
                    let last = (&[][..], &own_other[..]);
                    delete_rows(&connection, application.name(), id, last).await?;
                }
                let late = seen.late(&connection, release, id).await?;
                pending.extend(late.into_iter().map(Doomed::Listed));
                if !pending.is_empty() {
                    let passes = in_passes(&connection, application.name(), id, pending);
                    if let (_, Some(error)) = passes.await? {
                        return Err(error);
                    }
                }
                for table in ["domains", "tenant_impersonations"] {
                    delete_by_the_tenant_column(&connection, table, "tenant_id", id).await?;
                }
                of_the_tenant("tenant_gates").delete().await?;
                of_the_tenant("tenants").delete().await?;
                Ok(Some(gate.generation))
            })
            .await;
        match removed {
            Err(error) if attempt < attempts && a_second_run_can_cure(&error) => attempt += 1,
            removed => break removed,
        }
    };
    let removed = match own {
        None => removed?,
        Some(own) => {
            own.close().await;
            let on_its_own = format!(
                "the delete of the tenant `{id}` runs on a connection of its own to the \
                 application's database"
            );
            let removed = removed.map_err(|error| error.context(on_its_own))?;
            application.set_record_modification_state(true);
            removed
        }
    };

    let Some(generation) = removed else {
        return Ok(false);
    };
    database::deleted(id, Some(Generation::from(generation)));
    Ok(true)
}

/// Deletes the tenant with the ID `id`: its database, its directory on each disk, where
/// [`path`](crate::path) puts its files, its rows in each
/// [tenant table](crate::TenantryServiceProvider::tenant_table), its domains, and its row.
///
/// It reads the tenant's gate first, on the writer: its row in `tenant_gates`. A tenant whose row has
/// no gate makes it return [`Error::NoGate`] before it changes anything. On PostgreSQL, a delete
/// that joins a transaction at another level than READ COMMITTED returns
/// [`Error::DeleteNeedsReadCommitted`] then too.
///
/// Then it takes the tenant [down](down), inside the lock on the tenant's database, so no request
/// writes to a tenant that loses its database. A delete that joins a transaction takes it down
/// inside its transaction instead, as the order below says. The row goes last, so no new tenant
/// gets the ID while the database or a file stays. The rows of the tenant tables go in the
/// transaction that removes the row, so no new tenant reads them. A [`migrate`] or an [`up`] in
/// any process waits for the drop and the row, so it doesn't build the database again, or bring up
/// a tenant without one. Then it dispatches [`TenantDeleted`]. It works on the tenant's database in
/// [`central`](crate::central), so the [`run`] of another tenant can delete it.
///
/// The transaction takes its locks in one order. On PostgreSQL, it takes an advisory lock of the
/// tenant's ID first. Then it locks the tenant's gate, which [`create`] writes and nothing changes.
/// With one database for all tenants on PostgreSQL, MySQL, or MariaDB, each `redhaven_tenant_contract::hold`
/// of the tenant gives `Later` while the delete holds the gate. Then
/// it deletes the tenant's rows of each tenant table that a package marks as locked first. A
/// delete that joins a transaction takes the tenant down there. Then it locks the tenant's row.
/// Then it deletes the tenant's rows of each other tenant table, once, then its domains, then its
/// gate, then its row. Work of the tenant that writes a row with a foreign key to `tenants.id`
/// waits for the lock, and fails after the delete. When that work already holds a row that the
/// delete needs, the two deadlock, and the server ends either one: the work fails, or the delete
/// runs again and deletes the work's row. A row with a foreign key to another row of the tenant
/// waits and fails too, or makes the delete run again, and the next run deletes it. Work of the
/// tenant that writes a row without such a key doesn't wait. On MySQL and MariaDB, the delete of a
/// table waits for a row of the tenant that other work wrote and hasn't committed, and deletes it.
/// So such a row stays when the work writes it after the delete of its table. On PostgreSQL, the
/// delete of a table doesn't see a row that commits after the statement starts, so such a row
/// stays when it commits after the delete of its table starts. So give each tenant table a foreign
/// key to `tenants.id`, or to a table that has one.
///
/// On MySQL and MariaDB, the transaction runs at READ COMMITTED, on a connection of its own to the
/// application's database. At REPEATABLE READ, the default of both, a delete also locks the gap
/// beside each entry of an index that it reads, so an insert of another tenant beside the
/// tenant's rows would wait. The connection has the settings of the application's connection,
/// without its replica. The delete closes it when the transaction ends. A read after the delete,
/// in the same request or command, goes to the writer, as after any write. On PostgreSQL and
/// SQLite, the transaction runs on the application's connection. On PostgreSQL, it runs at READ
/// COMMITTED, so each statement reads the rows that committed before it. At REPEATABLE READ, it
/// would read each table as it was at its first statement, and keep a row that commits after that.
///
/// On MySQL and MariaDB, the delete reads each tenant table through an index whose first part is
/// the whole tenant column: a B-tree or hash index, and not an invisible or ignored one. It names
/// that index in its statement: `PRIMARY` when it is one, else the first by name. So it reads and
/// locks only the tenant's rows. When the statement finds no index of that name, error 1176,
/// because work dropped or hid it after the delete read the catalogue, the delete deletes the rows
/// without the index, in the same transaction. Without such an index, the server picks its own
/// plan. For a large tenant, that plan can be a scan of the whole table, and the delete waits for
/// each row of it that other work holds a lock on. So give each tenant table an index that starts
/// with its tenant column. A [join table](crate::TenantTable::join) gets the server's plan too.
///
/// The delete joins a transaction of the application's connection that is open in its own task:
/// inside `db::transaction`, or inside the `scope` of a transaction from `begin`. Then it runs as
/// a savepoint of that transaction, at its isolation level. It doesn't join a transaction from
/// `begin` outside its `scope`, or a transaction of another task: it runs apart from it, as other
/// work does, and waits for its locks. In a task that a transaction's task spawned, the framework
/// refuses each statement, so the delete fails before it changes anything. In the `testing`
/// environment, the delete runs on the application's connection, which the test holds in its
/// transaction, and joins it. A joined delete on PostgreSQL runs at the level of the transaction,
/// so it refuses one at another level than READ COMMITTED. A joined delete that fails leaves the
/// tenant up, because its take down rolls back with it. With a database for each tenant, the drop
/// comes before the transaction, so a joined delete that fails after the drop leaves the tenant up
/// without its database. A second delete does the rest. With the binary log on and
/// `binlog_format` at `STATEMENT`, MySQL and MariaDB refuse a write at READ COMMITTED. So there the
/// connection of its own keeps the level of the session, REPEATABLE READ by default. In each of
/// these cases, an insert of another tenant beside the tenant's rows can wait for the end of the
/// delete.
///
/// When its own transaction ends with a deadlock, a serialization failure, MariaDB's error 1020,
/// a foreign key error, or SQLite's busy error, the delete runs it again from the start. With
/// MariaDB's `innodb_snapshot_isolation` on, a row that other work changes during the delete
/// causes error 1020. It runs the transaction at most three times in all, and then returns the
/// last error. Its take down of the tenant runs again the same way, for SQLite's busy error alone. Work of the tenant that writes during
/// the delete causes each of these, and a later run deletes what it wrote. A row that stays causes
/// a foreign key error too, such as a row of another tenant, or of a table that isn't a tenant
/// table, that refers to a row of the tenant. The server's error doesn't say whose row refers, so
/// the delete runs three times: it deletes the tenant's rows three times, each run rolls back, and
/// then the delete returns the server's error. A failed run changes no row of the application's
/// connection, except in a table without transactions, such as one of MySQL's `MEMORY` or `MyISAM`
/// engine. A tenant table on another connection loses its rows in each run, in a statement that
/// commits apart. In a transaction that it joins, the delete runs once, and the error goes to the
/// transaction's owner. In the `testing` environment, the delete runs once, and returns the error.
///
/// Other work can still wait for the delete. A statement that reads the tenant's rows with a lock,
/// such as one that the server runs as a scan of a tenant table, waits for the end of the delete.
/// On MySQL and MariaDB, the server lowers its estimate of a table's rows by one for each row that
/// the delete marks, at once, before the delete commits. So when the tenant holds most of a table's
/// rows, the server can run another statement of that table, which used an index before, as a scan,
/// and that scan waits for the end of the delete. An index hint in that statement, such as `FORCE
/// INDEX`, keeps its index. `STATS_AUTO_RECALC` and `innodb_stats_include_delete_marked` don't
/// change the estimate. An insert of a value that a unique key holds in a row of the tenant, such
/// as its domain, waits for the end of the delete, and succeeds when the delete commits.
///
/// A delete whose future is dropped commits nothing. The framework closes its connection. The
/// server keeps the session and its locks until the statement that runs ends, or until its wait
/// for a lock times out, and then rolls the transaction back.
///
/// Work that started as the tenant before the delete still runs, such as a job. With a [database
/// for each tenant](crate::TenantryServiceProvider::tenant_database), once the row is gone, each
/// statement of that work in this process on the tenant's database fails with
/// [`Error::Deleted`]. So it writes nothing in the database of a new tenant with the same ID. Such
/// work in another process still reaches the database by its name. The process keeps the ID and
/// the generation of each tenant that it deletes until it ends.
///
/// A tenant table loses each row whose tenant column holds the ID. The tables go in the reverse
/// order of the provider's calls, so a table goes after the tables that refer to it. On an integer
/// column, an ID such as `07` holds no row, so the rows of the tenant `7` stay. A tenant model's
/// field gives the column's type. For a table without one, the delete reads the type from the
/// database. A tenant model on another connection loses its rows there, in a statement that
/// commits outside the transaction. A tenant model that names the application's connection loses
/// them in the transaction. A tenant table that the connection doesn't have holds no rows there,
/// and the delete skips it. With a [database for each
/// tenant](crate::TenantryServiceProvider::tenant_database), such a table goes with the drop.
///
/// A package can name its own tenant tables, with `tenant_table!` of the crate `redhaven-tenant-contract`.
/// Their rows go too, on the application's connection, after the rows of the provider's tables. So
/// a table of the provider can refer to them. They go in the order of their names. A table that the
/// provider names keeps the provider's column. The guard doesn't check the tables of packages.
///
/// The rows of a package's table go on the application's connection only. Rows that a package
/// wrote on another connection stay, and the application deletes them itself.
///
/// Each process records the tenant tables of its release in the central table `tenant_tables` at
/// boot. The delete reads that list before it changes anything, and again after the tenant tables.
/// The second read runs on a connection of its own, outside the transaction, so it sees each entry
/// committed since, and takes no lock. So the delete also deletes the tenant's rows of each table
/// that another release named, while the table has the entry's column: a table of the release
/// after, during a deploy, or of the release before a rollback. An entry whose table or column is
/// missing at the first read is looked at again at the second. Such a table goes with the tables
/// that the provider names, after the tables that a package marks as locked first when an entry
/// marks it. While the list has such a table, each table goes in a savepoint, and a table that a
/// foreign key keeps goes in a later pass. A number column takes only an ID that is a whole number
/// in the column's range, with no leading zero, and so a text ID never reaches it.
///
/// In the `testing` environment, the database stays, because tests share it. The directory
/// doesn't stay, so a test that deletes a tenant needs a `storage::fake` of each disk.
///
/// The tenant's values in a store that the tenants share stay until they expire, because the
/// framework can't remove the values of one [`key`](crate::key) prefix. A new tenant with the
/// same ID gets another generation in its keys, so it reads none of them.
///
/// # Errors
///
/// Returns [`Error::UnreachableTenantTable`] when the list names a tenant table on a connection
/// that this process doesn't have. It changes nothing then, unless the read at the end of the
/// transaction found it, and then the tenant stays down. Returns [`Error::NoGate`] when the tenant
/// has no gate, and on PostgreSQL [`Error::DeleteNeedsReadCommitted`] when it joins a transaction
/// at another level than READ COMMITTED. Neither changes anything. Returns an error when the tenant doesn't exist, when the
/// database can't be dropped, when a disk can't delete the directory, when the server refuses the
/// connection of its own, such as at its connection limit, or when the last run of the transaction
/// fails. The tenant stays then, down, unless the delete joined a transaction, and a second
/// `delete` does the rest. An [`up`] of the tenant then returns
/// [`Error::Unmigrated`]. It also returns the error of a listener that fails, and the tenant is
/// gone then. A tenant migration that calls it gets [`Error::MigratesInMigration`], and the tenant
/// stays up.
pub async fn delete(id: impl Into<TenantId>) -> laravel::Result<()> {
    let unlocked = database::Unlocked::here()?;
    let id = id.into();
    let tenant = known(id.clone()).await?;
    let joins_a_transaction = central(|| refuses_or_joins(&id)).await?;
    let release = entries();
    let seen = central(|| tables::seen(&release, &id)).await?;

    let removed = async {
        delete_files(&id).await?;
        central(|| remove(&id, &release, seen)).await
    };
    let down = async {
        if joins_a_transaction {
            return Ok(());
        }
        again_while_sqlite_is_busy(|| set_down(&id, true)).await
    };
    let destroyed = central(|| database::destroy(unlocked, &tenant, down, removed));
    if !Box::pin(destroyed).await? {
        return Err(Error::UnknownTenant { id: tenant.id }.into());
    }
    TenantDeleted { tenant }.dispatch().await
}

async fn delete_files(id: &TenantId) -> laravel::Result<()> {
    let directory = tenant::directory(id);
    let mut deleted = Ok(());
    for name in laravel::config().filesystems.disks.keys() {
        let Ok(disk) = storage::disk(name) else {
            continue;
        };
        deleted = deleted.and(disk.delete_directory(&directory).await);
    }

    deleted
}

/// Changes what the application keeps about the tenant with the ID `id`, and returns the tenant.
/// `change` gets the tenant's [`data`](Tenant::data).
///
/// ```no_run
/// # async fn example() -> laravel::Result<()> {
/// use redhaven_tenantry::{TenantId, tenants};
/// use serde_json::json;
///
/// tenants::update("acme".parse::<TenantId>()?, |data| data["plan"] = json!("pro")).await?;
/// # Ok(())
/// # }
/// ```
///
/// The read and the write are one transaction that locks the tenant's row, so two changes at the
/// same time both stay. It dispatches [`TenantUpdated`].
///
/// # Errors
///
/// Returns an error when the tenant doesn't exist, or when a query fails. It also returns the
/// error of a listener that fails, and the change stays then. [`add_domain`] and
/// [`remove_domain`] do the same.
pub async fn update(
    id: impl Into<TenantId>,
    change: impl FnOnce(&mut Value) + Send,
) -> laravel::Result<Tenant> {
    #[derive(db::FromRow)]
    struct Stored {
        #[db(json)]
        data: Value,
    }

    let id = id.into();

    central(|| {
        db::transaction(async |_| {
            let tenant = || db::table("tenants").filter(col("id").eq(id.as_str()));
            tenant().update(values! { id: id.as_str() }).await?;
            let stored = tenant().select(["data"]).lock_for_update();
            let Some(Stored { mut data }) = stored.get().await?.pop() else {
                return Err(Error::UnknownTenant { id: id.clone() }.into());
            };
            change(&mut data);
            tenant().update(values! { data: &data }).await?;
            Ok(())
        })
    })
    .await?;

    updated(id).await
}

/// Adds `domain` to the domains that serve the tenant with the ID `id`, and returns the tenant.
/// It dispatches [`TenantUpdated`].
///
/// # Errors
///
/// Returns an error when the tenant doesn't exist, when the domain already serves a tenant, when
/// the domain is a central domain or isn't a host name, or when the query fails.
pub async fn add_domain(
    id: impl Into<TenantId>,
    domain: impl AsRef<str>,
) -> laravel::Result<Tenant> {
    let id = id.into();
    let domain = served(domain.as_ref())?;
    known(id.clone()).await?;
    central(|| async {
        let domains = || db::table("domains");
        let taken = || Error::DomainTaken {
            domain: domain.as_str().to_owned(),
        };
        if domains()
            .filter(col("domain").eq(domain.as_str()))
            .exists()
            .await?
        {
            return Err(taken().into());
        }
        let added = domains().insert(values! { domain: domain.as_str(), tenant_id: id.as_str() });
        match added.await {
            Err(error) if db::is_unique_violation(&error) => Err(taken().into()),
            added => added.map(drop),
        }
    })
    .await?;

    updated(id).await
}

/// Removes `domain` from the domains that serve the tenant with the ID `id`, and returns the
/// tenant. It dispatches [`TenantUpdated`]. A tenant can lose its last domain, because another
/// [resolver](crate::by) can still find it.
///
/// # Errors
///
/// Returns an error when the tenant doesn't exist, when the domain doesn't serve the tenant, or
/// when the query fails.
pub async fn remove_domain(
    id: impl Into<TenantId>,
    domain: impl AsRef<str>,
) -> laravel::Result<Tenant> {
    let id = id.into();
    let written = domain.as_ref();
    let domain = Host::of_request(written);
    known(id.clone()).await?;
    let removed = central(|| async {
        let remove = |domain: &str| {
            let serving = db::table("domains").filter(col("tenant_id").eq(id.as_str()));
            serving.filter(col("domain").eq(domain)).delete()
        };
        match remove(written).await? {
            0 => remove(domain.as_str()).await,
            removed => Ok(removed),
        }
    })
    .await?;
    if removed == 0 {
        return Err(Error::UnknownDomain {
            domain: domain.into(),
        }
        .into());
    }

    updated(id).await
}

fn served(domain: &str) -> Result<Host, Error> {
    let domain = Host::written(domain);
    if !domain.is_a_name() {
        return Err(Error::InvalidDomain {
            domain: domain.into(),
        });
    }
    if host::central_domains().contains(&domain) {
        return Err(Error::CentralDomain {
            domain: domain.into(),
        });
    }

    Ok(domain)
}

async fn updated(id: TenantId) -> laravel::Result<Tenant> {
    let tenant = known(id).await?;
    let event = TenantUpdated {
        tenant: tenant.clone(),
    };
    event.dispatch().await?;

    Ok(tenant)
}

/// Takes the tenant with the ID `id` down for maintenance. Each request for the tenant then gets a
/// 503, until [`up`] brings the tenant back. [`run`](crate::run) still works, so jobs and commands
/// still reach the tenant.
///
/// # Errors
///
/// Returns an error when the tenant doesn't exist, or when the query fails.
pub async fn down(id: impl Into<TenantId>) -> laravel::Result<()> {
    let id = id.into();
    known(id.clone()).await?;
    set_down(&id, true).await
}

/// Brings the tenant with the ID `id` back from [maintenance](down).
///
/// With a [tenant database](crate::TenantryServiceProvider::tenant_database), it takes the lock on
/// the tenant's database, so it waits for a [`delete`] or a [`migrate`] of the tenant in any
/// process. Inside the lock, it brings the tenant up only when the database has each tenant
/// migration. It reads the database in [`central`](crate::central), so the [`run`] of another
/// tenant can bring it up.
///
/// # Errors
///
/// Returns an error when the tenant doesn't exist, or when a query fails. It returns
/// [`Error::Unmigrated`] when the tenant's database doesn't have each tenant migration, such as
/// after a [`delete`] that failed after its drop. The tenant stays down then. A tenant migration
/// that calls it gets [`Error::MigratesInMigration`].
pub async fn up(id: impl Into<TenantId>) -> laravel::Result<()> {
    let unlocked = database::Unlocked::here()?;
    let id = id.into();
    let tenant = known(id.clone()).await?;

    central(|| database::when_migrated(unlocked, &tenant, set_down(&id, false))).await
}

async fn set_down(id: &TenantId, down: bool) -> laravel::Result<()> {
    central(|| {
        db::table("tenants")
            .filter(col("id").eq(id.as_str()))
            .update(values! { down: down })
    })
    .await?;
    Ok(())
}

/// Runs `work` as the tenant with the ID `tenant`, such as the rest of a request.
///
/// ```no_run
/// # use laravel::model::model;
/// # #[model]
/// # pub struct Note { pub id: i64 }
/// # async fn example() -> laravel::Result<()> {
/// let acme: redhaven_tenantry::TenantId = "acme".parse()?;
/// let notes = redhaven_tenantry::run(acme, || Note::query().count()).await?;
/// # Ok(())
/// # }
/// ```
///
/// Inside `work`, [`id`](crate::id) returns the tenant's ID and [`scope`](crate::scope) filters on it. With a
/// [tenant database](crate::TenantryServiceProvider::tenant_database), the tenant's database is
/// also the default connection of `work`. With the `tenants` table, it reads the tenant's
/// generation for [`key`](crate::key) from the tenant's gate in `tenant_gates`, once in each
/// request, job, or command. An ID without a gate names no tenant, and its work gets no
/// generation.
///
/// `work` is a closure, because a query picks its connection when it is built. The closure runs
/// as the tenant, so what it builds belongs to the tenant.
///
/// Only work awaited inside `work` runs as the tenant. A task spawned from `work` does not, so
/// spawn it with [`spawn`](crate::spawn).
///
/// # Errors
///
/// Returns the error of `work`. With the `tenants` table, it also returns the error of the read
/// of the tenant's generation, and then `work` doesn't run.
pub async fn run<T, F, W>(tenant: impl Into<TenantId>, work: F) -> laravel::Result<T>
where
    F: FnOnce() -> W,
    W: IntoFuture<Output = laravel::Result<T>>,
{
    run_as(tenant.into(), None, work).await?
}

pub(crate) async fn run_as<T, F, W>(
    id: TenantId,
    mut tenant: Option<Arc<Tenant>>,
    work: F,
) -> laravel::Result<T>
where
    F: FnOnce() -> W,
    W: IntoFuture<Output = T>,
{
    let generation = Box::pin(generation_of(&id)).await?;
    if let Some(connection) = tenant::connection(&id)
        && !database::is_registered(&connection)
    {
        let registered = async {
            let row = match &tenant {
                Some(row) => Arc::clone(row),
                None => Arc::new(known(id.clone()).await?),
            };
            tenant = Some(Arc::clone(&row));
            database::register(&row).await
        };
        if let Err(error) = Box::pin(registered).await {
            laravel::report(error);
        }
    }

    Ok(tenant::within(id, tenant, generation, work).await)
}

async fn generation_of(id: &TenantId) -> laravel::Result<Option<Generation>> {
    if let Some(Scope::Tenant(current, _, generation)) = Scope::current()
        && current == *id
    {
        return Ok(generation);
    }
    if !laravel::config()
        .get::<Tenancy>()
        .is_some_and(Tenancy::keeps_tenants)
    {
        return Ok(None);
    }
    let stale = STALE_READS.load(Ordering::SeqCst);
    laravel::once_for((id.clone(), stale), read_generation).await
}

static STALE_READS: AtomicU64 = AtomicU64::new(0);

async fn read_generation((id, _): (TenantId, u64)) -> laravel::Result<Option<Generation>> {
    let read = central(|| {
        db::table("tenant_gates")
            .filter(col("id").eq(id.as_str()))
            .value::<String>("generation")
    });
    let generation = read.await.inspect_err(|_| {
        STALE_READS.fetch_add(1, Ordering::SeqCst);
    })?;
    Ok(generation.map(Generation::from))
}

pub(crate) async fn run_read<T, F, W>(tenant: Tenant, work: F) -> laravel::Result<T>
where
    F: FnOnce() -> W,
    W: IntoFuture<Output = T>,
{
    let id = tenant.id.clone();

    run_as(id, Some(Arc::new(tenant)), work).await
}

/// Job middleware that runs a job as the tenant with the ID `tenant`. A worker runs each job with
/// no tenant, so the job carries the ID of its tenant and names this middleware:
///
/// ```no_run
/// use laravel::queue::{IntoMiddleware, Queueable, job};
///
/// #[derive(Queueable)]
/// pub struct SendInvoice {
///     pub tenant_id: redhaven_tenantry::TenantId,
///     pub invoice_id: i64,
/// }
///
/// #[job]
/// impl SendInvoice {
///     fn middleware(&self) -> impl IntoMiddleware {
///         redhaven_tenantry::in_tenant(self.tenant_id.clone())
///     }
///
///     async fn handle(self) -> laravel::Result<()> {
///         // This code runs as the tenant...
///         Ok(())
///     }
/// }
/// ```
///
/// Dispatch the job with `tenant_id: redhaven_tenantry::id()?`. A model in a field of the job is
/// read before the middleware runs, so carry the ID of a tenant's model, not the model.
#[middleware]
pub async fn in_tenant(next: Next, tenant: TenantId) -> laravel::Result<()> {
    run_as(tenant, None, || next.run()).await?
}

/// Runs the pending tenant migrations on the database of the tenant with the ID `tenant`, and
/// returns how many migrations ran. Call it after you add a tenant migration.
/// [`tenants::create`](crate::tenants::create) calls it for a new tenant. The migrations run as
/// the tenant, so their code can read [`id`](crate::id).
///
/// On PostgreSQL, MySQL, and MariaDB, it creates the database first when the server doesn't have
/// it. SQLite creates its own file. The migrations of one tenant run in one process at a time. A
/// [`delete`] of the tenant that ends first stops it, so it doesn't build the database again.
///
/// It dispatches [`TenantEntered`](crate::TenantEntered) before it takes the lock on the
/// tenant's database. So a listener can migrate, create, or delete another tenant, and no two
/// processes wait for each other without end.
///
/// # Errors
///
/// Returns an error when the application has no
/// [tenant database](crate::TenantryServiceProvider::tenant_database), when the tenant doesn't
/// exist, when it can't read the tenant's generation, or when a migration fails. A tenant
/// migration that calls it gets [`Error::MigratesInMigration`], because the migrations hold the
/// lock on their tenant's database.
pub async fn migrate(tenant: impl Into<TenantId>) -> laravel::Result<usize> {
    let id = tenant.into();
    if tenant::central_connection().is_none() {
        return Err(Error::NoTenantDatabase.into());
    }
    let tenant = match Scope::current() {
        Some(Scope::Tenant(current, Some(tenant), _)) if current == id => tenant,
        _ => Arc::new(known(id).await?),
    };

    prepare(&tenant).await
}

pub(crate) async fn prepare(tenant: &Tenant) -> laravel::Result<usize> {
    let generation = generation_of(&tenant.id).await?;
    let building = BUILDING.try_with(|id| *id == tenant.id) == Ok(true);
    let still_known = async {
        if !building {
            known(tenant.id.clone()).await?;
        }
        Ok(())
    };

    database::prepare(tenant, generation, still_known).await
}

redhaven_tenant_contract::tenancy!(
    redhaven_tenant_contract::Tenancy::new(env!("CARGO_PKG_NAME"))
        .visits(visit, hold, connection, list)
);

fn keeps_tenants() -> bool {
    laravel::config()
        .get::<Tenancy>()
        .is_some_and(Tenancy::keeps_tenants)
}

fn visit(current: Current, work: Work) -> Reaching {
    Box::pin(async move {
        match current {
            Current::Central => {
                central(|| work).await;
                Ok(Reach::Yes)
            }
            Current::Tenant(id) => Ok(visit_tenant(id, work).await?),
            _ => Err(Error::NoTenant.into()),
        }
    })
}

async fn visit_tenant(id: Id, work: Work) -> laravel::Result<Reach> {
    let Ok(id) = TenantId::new(id.as_str()) else {
        return Ok(Reach::Gone);
    };
    if !keeps_tenants() {
        tenant::within(id, None, None, || work).await;
        return Ok(Reach::Yes);
    }
    if tenant::connection(&id).is_none() {
        let generation = read_gate(&id).await?;
        tenant::within(id, None, generation.map(Generation::from), || work).await;
        return Ok(Reach::Yes);
    }
    let row = find(&id).await?;
    let gate = read_gate(&id).await?;
    let (Some(row), Some(generation)) = (row, gate) else {
        return Ok(Reach::Gone);
    };
    let row = Arc::new(row);
    database::register(&row).await?;
    let generation = Some(Generation::from(generation));
    tenant::within(id, Some(row), generation, || work).await;

    Ok(Reach::Yes)
}

#[derive(db::FromRow)]
struct Gate {
    generation: String,
}

async fn read_gate(id: &TenantId) -> laravel::Result<Option<String>> {
    let gate = central(|| {
        db::table("tenant_gates")
            .select(["generation"])
            .filter(col("id").eq(id.as_str()))
            .get::<Gate>()
    });

    Ok(gate.await?.pop().map(|gate| gate.generation))
}

fn hold() -> Reaching {
    let scope = Scope::current();
    let keeps_tenants = keeps_tenants();

    Box::pin(async move {
        if !keeps_tenants {
            return Ok(Reach::Yes);
        }
        if !db::in_transaction()? {
            return Err(Error::HoldOutsideATransaction.into());
        }
        let Some(Scope::Tenant(id, _, generation)) = scope else {
            return Err(Error::NoTenant.into());
        };
        let held = match tenant::central_connection() {
            Some(_) => central(|| read_gate(&id)).await.map(|gate| match gate {
                Some(gate) => Gated::Read(gate),
                None => Gated::Absent,
            }),
            None => gate_of_this_transaction(&id).await,
        };
        let reach = match held? {
            Gated::Read(gate) if Some(gate.as_str()) != generation.as_deref() => Reach::Gone,
            Gated::Read(_) => Reach::Yes,
            Gated::Busy => Reach::Later,
            Gated::Absent => without_a_gate(&id, generation.is_some()).await?,
        };
        if reach == Reach::Gone {
            STALE_READS.fetch_add(1, Ordering::SeqCst);
        }

        Ok(reach)
    })
}

enum Gated {
    Read(String),
    Busy,
    Absent,
}

const SHARE_THE_GATE_UNLESS_A_DELETE_HOLDS_IT_OR_WAITS_FOR_IT: &str = "SELECT generation, \
    pg_try_advisory_xact_lock_shared(hashtextextended($1, 1936028277)) FROM tenant_gates WHERE id \
    = $2 FOR KEY SHARE SKIP LOCKED";

const WHETHER_A_DELETE_HOLDS_THE_GATE: &str =
    "SELECT EXISTS (SELECT 1 FROM tenant_gates WHERE id = $1)";

async fn gate_of_this_transaction(id: &TenantId) -> laravel::Result<Gated> {
    let connection = db::default_connection()?;
    if matches!(connection.driver(), Driver::MySql | Driver::MariaDb)
        && rolls_back_the_transaction_on_a_lock_error(&connection).await?
    {
        return Err(Error::RollsBackOnTimeout.into());
    }
    let (share, share_or_fail) = match connection.driver() {
        Driver::Postgres => return gate_on_postgres(&connection, id).await,
        Driver::MySql => (
            "SELECT generation FROM tenant_gates WHERE id = ? FOR SHARE SKIP LOCKED",
            "SELECT generation FROM tenant_gates WHERE id = ? FOR SHARE NOWAIT",
        ),
        Driver::MariaDb => (
            "SELECT generation FROM tenant_gates WHERE id = ? LOCK IN SHARE MODE SKIP LOCKED",
            "SELECT generation FROM tenant_gates WHERE id = ? LOCK IN SHARE MODE NOWAIT",
        ),
        Driver::Sqlite => {
            let read = "SELECT generation FROM tenant_gates WHERE id = ?";
            let gate = connection
                .query(read)
                .bind(id.as_str())
                .select_one()
                .await?;
            return gate.map_or(Ok(Gated::Absent), |gate| Ok(Gated::Read(gate.try_get(0)?)));
        }
    };
    let gate = connection.query(share).bind(id.as_str()).select_one();
    if let Some(gate) = gate.await? {
        return Ok(Gated::Read(gate.try_get(0)?));
    }
    let locked = connection
        .query(share_or_fail)
        .bind(id.as_str())
        .select_one();
    match locked.await {
        Err(error) if is_locked(&error) => Ok(Gated::Busy),
        Err(error) => Err(error),
        Ok(Some(_)) => Ok(Gated::Busy),
        Ok(None) => Ok(Gated::Absent),
    }
}

static ROLLS_BACK_THE_TRANSACTION_ON_A_LOCK_ERROR: OnceLock<bool> = OnceLock::new();

async fn rolls_back_the_transaction_on_a_lock_error(
    connection: &Connection,
) -> laravel::Result<bool> {
    if let Some(rolls_back) = ROLLS_BACK_THE_TRANSACTION_ON_A_LOCK_ERROR.get() {
        return Ok(*rolls_back);
    }
    let set_at_the_start_of_the_server = "SELECT @@GLOBAL.innodb_rollback_on_timeout";
    let set = connection.query(set_at_the_start_of_the_server);
    let rolls_back = set.scalar::<i64>().await? == Some(1);

    Ok(*ROLLS_BACK_THE_TRANSACTION_ON_A_LOCK_ERROR.get_or_init(|| rolls_back))
}

fn is_locked(error: &laravel::Error) -> bool {
    let lock_wait_ends_at_once = [3572, 1205];
    let server = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error);

    server.is_some_and(|server| {
        server
            .mysql_errno
            .is_some_and(|errno| lock_wait_ends_at_once.contains(&errno))
    })
}

async fn gate_on_postgres(connection: &Connection, id: &TenantId) -> laravel::Result<Gated> {
    let gate = connection
        .query(SHARE_THE_GATE_UNLESS_A_DELETE_HOLDS_IT_OR_WAITS_FOR_IT)
        .bind(id.as_str())
        .bind(id.as_str())
        .select_one();
    if let Some(gate) = gate.await? {
        let shared: bool = gate.try_get(1)?;
        return Ok(match gate.try_get(0)? {
            generation if shared => Gated::Read(generation),
            _ => Gated::Busy,
        });
    }
    let held = connection.query(WHETHER_A_DELETE_HOLDS_THE_GATE);
    let held = held.bind(id.as_str()).scalar::<bool>().await?;

    Ok(if held == Some(true) {
        Gated::Busy
    } else {
        Gated::Absent
    })
}

async fn without_a_gate(id: &TenantId, entered_a_tenant: bool) -> laravel::Result<Reach> {
    let found = central(|| async {
        let connection = db::default_connection()?;
        let latest = match connection.driver() {
            Driver::Postgres => "SELECT 1 FROM tenants WHERE id = $1",
            Driver::MySql => "SELECT 1 FROM tenants WHERE id = ? FOR SHARE NOWAIT",
            Driver::MariaDb => "SELECT 1 FROM tenants WHERE id = ? LOCK IN SHARE MODE NOWAIT",
            Driver::Sqlite => "SELECT 1 FROM tenants WHERE id = ?",
        };
        connection
            .query(latest)
            .bind(id.as_str())
            .select_one()
            .await
    });
    match found.await {
        Err(error) if is_locked(&error) => Ok(Reach::Later),
        Err(error) => Err(error),
        Ok(Some(_)) => {
            laravel::report(Error::NoGate { id: id.clone() });
            Ok(Reach::Later)
        }
        Ok(None) if entered_a_tenant => Ok(Reach::Gone),
        Ok(None) => Ok(Reach::Yes),
    }
}

fn connection() -> Option<String> {
    match Scope::current() {
        Some(Scope::Tenant(id, ..)) => tenant::connection(&id),
        _ => None,
    }
}

fn list(after: Option<Id>, limit: u32) -> Listing {
    let keeps_tenants = keeps_tenants();

    Box::pin(async move {
        if !keeps_tenants {
            return Err(Error::NoTenantsTable.into());
        }
        let ids = central(|| {
            let ids = db::table("tenants").select(["id"]).order_by("id");
            let ids = match &after {
                Some(after) => ids.filter(col("id").gt(after.as_str())),
                None => ids,
            };
            ids.limit(u64::from(limit)).pluck::<String>("id")
        });
        let ids = ids.await?;

        Ok(ids.iter().map(|id| Id::from(id.as_str())).collect())
    })
}
