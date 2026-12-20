//! The list of tenant tables in the database: the central table `tenant_tables`. Each process
//! records the tenant tables of its release there at boot, and each delete of a tenant reads it,
//! so a delete reaches the tables of every release.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use laravel::config::app::Environment;
use laravel::db::{self, Connection, DatabaseError, Driver, QueryInfo, values};
use laravel::time::ToSpan;

use crate::{Error, TenantId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) connection: String,
    pub(crate) table: String,
    pub(crate) column: String,
    pub(crate) prefix: bool,
    pub(crate) locked_first: bool,
}

impl Entry {
    fn deletes_the_same_rows_as(&self, other: &Self) -> bool {
        self.connection == other.connection
            && self.table == other.table
            && self.column == other.column
            && self.prefix == other.prefix
    }

    fn is_named_by(&self, release: &[Self]) -> bool {
        release.iter().any(|it| it.deletes_the_same_rows_as(self))
    }
}

#[derive(db::FromRow)]
struct Listed {
    id: i64,
    connection_name: String,
    table_name: String,
    column_name: String,
    prefix: bool,
    locked_first: bool,
}

impl From<Listed> for (i64, Entry) {
    fn from(listed: Listed) -> Self {
        let entry = Entry {
            connection: listed.connection_name,
            table: listed.table_name,
            column: listed.column_name,
            prefix: listed.prefix,
            locked_first: listed.locked_first,
        };
        (listed.id, entry)
    }
}

const THE_LIST: &str = "SELECT id, connection_name, table_name, column_name, prefix, locked_first \
    FROM tenant_tables ORDER BY id";

const THE_LATEST_LIST_ON_INNODB: &str = "SELECT id, connection_name, table_name, column_name, \
    prefix, locked_first FROM tenant_tables ORDER BY id LOCK IN SHARE MODE";

async fn read(connection: &Connection, latest: bool) -> laravel::Result<Vec<(i64, Entry)>> {
    let list = match connection.driver() {
        Driver::MySql | Driver::MariaDb if latest => THE_LATEST_LIST_ON_INNODB,
        _ => THE_LIST,
    };
    let listed = connection
        .query(list)
        .use_write_connection()
        .select_as::<Listed>()
        .await?;

    Ok(listed.into_iter().map(Into::into).collect())
}

fn testing() -> bool {
    laravel::config().app.env == Environment::Testing
}

const RUNS_ON_A_DUPLICATE: u32 = 3;

async fn record(release: &[Entry]) -> laravel::Result<Vec<(i64, Entry)>> {
    for _ in 1..RUNS_ON_A_DUPLICATE {
        match record_once(release).await {
            Err(error) if db::is_unique_violation(&error) => {}
            recorded => return recorded,
        }
    }

    record_once(release).await
}

async fn record_once(release: &[Entry]) -> laravel::Result<Vec<(i64, Entry)>> {
    let connection = db::default_connection()?;
    connection
        .transaction(async |_| {
            let listed = read(&connection, false).await?;
            let missing: Vec<_> = release
                .iter()
                .filter(|entry| !listed.iter().any(|(_, listed)| listed == *entry))
                .map(|entry| {
                    values! {
                        connection_name: entry.connection.as_str(),
                        table_name: entry.table.as_str(),
                        column_name: entry.column.as_str(),
                        prefix: entry.prefix,
                        locked_first: entry.locked_first,
                    }
                })
                .collect();
            if !missing.is_empty() {
                connection.table("tenant_tables").insert(missing).await?;
            }
            Ok(listed)
        })
        .await
}

tokio::task_local! {
    static RECORDS: ();
}

pub(crate) async fn record_at_boot(release: Vec<Entry>) {
    let mut distinct: Vec<Entry> = Vec::new();
    for entry in release {
        if !distinct.contains(&entry) {
            distinct.push(entry);
        }
    }
    match record(&distinct).await {
        Ok(listed) => warn_of_the_tables_of_other_releases(&listed, &distinct).await,
        Err(error) => {
            let refusal = Arc::new(Refusal::of(&distinct));
            refusal.after(&error);
            db::manager().before_executing({
                let refusal = Arc::clone(&refusal);
                move |query| refusal.check(query)
            });
            again_each_second(distinct, refusal);
        }
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "the record belongs to no tenant: it writes the tables of the release, in the list"
)]
fn again_each_second(release: Vec<Entry>, refusal: Arc<Refusal>) {
    laravel::task::spawn(async move {
        loop {
            laravel::task::sleep(1.second()).await;
            match RECORDS.scope((), record(&release)).await {
                Ok(listed) => {
                    refusal.refusing.store(false, Ordering::Release);
                    warn_of_the_tables_of_other_releases(&listed, &release).await;
                    return;
                }
                Err(error) => refusal.after(&error),
            }
        }
    });
}

struct Refusal {
    refusing: AtomicBool,
    cause: Mutex<String>,
    connections: Vec<String>,
}

impl Refusal {
    fn of(release: &[Entry]) -> Self {
        let application = laravel::config().database.default.clone();
        let named = release.iter().map(|entry| entry.connection.clone());
        let connections = std::iter::once(application).chain(named).collect();

        Self {
            refusing: AtomicBool::new(false),
            cause: Mutex::new(String::new()),
            connections,
        }
    }

    fn after(&self, error: &laravel::Error) {
        let refuses = !is_missing(error);
        if refuses {
            *self.cause.lock().unwrap_or_else(PoisonError::into_inner) = format!("{error:#}");
        }
        self.refusing.store(refuses, Ordering::Release);
    }

    fn check(&self, query: &QueryInfo) -> laravel::Result<()> {
        if query.read || !self.refusing.load(Ordering::Acquire) {
            return Ok(());
        }
        if RECORDS.try_with(|()| ()).is_ok() || !self.connections.contains(&query.connection) {
            return Ok(());
        }
        let cause = self.cause.lock().unwrap_or_else(PoisonError::into_inner);

        Err(Error::Unrecorded {
            cause: cause.clone(),
        }
        .into())
    }
}

fn is_missing(error: &laravel::Error) -> bool {
    let no_list_or_no_database_on_postgres = ["42P01", "3D000"];
    let no_list_or_no_database_on_mysql = [1146, 1049];
    let server = error
        .downcast_ref::<DatabaseError>()
        .and_then(DatabaseError::as_server_error);

    server.is_some_and(|server| {
        server
            .code
            .as_deref()
            .is_some_and(|code| no_list_or_no_database_on_postgres.contains(&code))
            || server
                .mysql_errno
                .is_some_and(|errno| no_list_or_no_database_on_mysql.contains(&errno))
            || server.message.starts_with("no such table")
    })
}

async fn warn_of_the_tables_of_other_releases(listed: &[(i64, Entry)], release: &[Entry]) {
    let Ok(application) = db::default_connection() else {
        return;
    };
    for (_, entry) in listed
        .iter()
        .filter(|(_, entry)| !entry.is_named_by(release))
    {
        let Some(Ok(connection)) = connection_of(entry, &application) else {
            continue;
        };
        let Ok(Some(_)) = type_of_the_column(&connection, entry).await else {
            continue;
        };
        let name = match entry.connection.as_str() {
            "" => application.name(),
            named => named,
        };
        tracing::warn!(
            "the table `{}` on the connection `{name}` is a tenant table of another release, and \
             this release doesn't name it; this process deletes a tenant's rows there while it \
             has the column `{}`. That is expected in a process of the release before during a \
             deploy, and after a rollback. If this release stopped naming it on purpose, rename \
             or drop that column in a migration to keep the rows.",
            entry.table,
            entry.column,
        );
    }
}

fn connection_of(entry: &Entry, application: &Connection) -> Option<laravel::Result<Connection>> {
    if entry.connection.is_empty() {
        return Some(Ok(application.clone()));
    }
    let config = laravel::config();
    let has = config.database.connections.contains_key(&entry.connection);

    has.then(|| db::connection(&entry.connection))
}

async fn type_of_the_column(
    connection: &Connection,
    entry: &Entry,
) -> laravel::Result<Option<String>> {
    let columns = connection.schema().columns(entry.table.as_str()).await?;
    let column = columns
        .into_iter()
        .find(|column| column.name == entry.column);

    Ok(column.map(|column| column.type_name))
}

#[derive(Clone)]
pub(crate) struct Live {
    pub(crate) entry: Entry,
    type_name: String,
}

impl Live {
    pub(crate) fn takes(&self, driver: Driver, id: &TenantId) -> bool {
        let name = self.type_name.to_ascii_lowercase();
        if self.entry.prefix || !name.contains("int") {
            return true;
        }
        if driver == Driver::Sqlite || name.contains("bigint") {
            id.is_a::<i64>()
        } else if name.contains("smallint") {
            id.is_a::<i16>()
        } else {
            id.is_a::<i32>()
        }
    }
}

#[derive(Default)]
pub(crate) struct Seen {
    read: bool,
    ids: Vec<i64>,
    marked: Vec<Entry>,
    live: Vec<Live>,
}

pub(crate) async fn seen(release: &[Entry], id: &TenantId) -> laravel::Result<Seen> {
    if testing() {
        return Ok(Seen::default());
    }
    let application = db::default_connection()?;
    let listed = read(&application, false).await?;
    let marked = listed.iter().map(|(_, entry)| entry).chain(release);
    let marked = marked.filter(|entry| entry.locked_first).cloned().collect();
    let ids = listed.iter().map(|(id, _)| *id).collect();
    let live = live(&application, release, listed, id).await?;

    Ok(Seen {
        read: true,
        ids,
        marked,
        live,
    })
}

async fn live(
    connection: &Connection,
    release: &[Entry],
    listed: Vec<(i64, Entry)>,
    id: &TenantId,
) -> laravel::Result<Vec<Live>> {
    let mut unnamed = Vec::new();
    for (_, entry) in listed {
        if entry.is_named_by(release) {
            continue;
        }
        let Some(on) = connection_of(&entry, connection) else {
            return Err(Error::UnreachableTenantTable {
                id: id.clone(),
                connection: entry.connection,
                table: entry.table,
            }
            .into());
        };
        unnamed.push((on, entry));
    }
    let mut live = Vec::new();
    for (on, entry) in unnamed {
        if let Some(type_name) = type_of_the_column(&on?, &entry).await? {
            live.push(Live { entry, type_name });
        }
    }

    Ok(live)
}

impl Seen {
    pub(crate) fn has_a_live_entry(&self) -> bool {
        !self.live.is_empty()
    }

    pub(crate) fn marks(&self, connection: &str, table: &str) -> bool {
        let marks = |it: &&Entry| it.connection == connection && it.table == table;
        self.marked.iter().any(|it| marks(&it))
    }

    pub(crate) fn split(&self) -> (Vec<Live>, Vec<Live>) {
        let mut marked: Vec<Live> = Vec::new();
        let mut other: Vec<Live> = Vec::new();
        for live in &self.live {
            let is_marked = self.marks(&live.entry.connection, &live.entry.table);
            let into = if is_marked { &mut marked } else { &mut other };
            if !into
                .iter()
                .any(|it| it.entry.deletes_the_same_rows_as(&live.entry))
            {
                into.push(live.clone());
            }
        }
        (marked, other)
    }

    pub(crate) async fn late(
        &self,
        connection: &Connection,
        release: &[Entry],
        id: &TenantId,
    ) -> laravel::Result<Vec<Live>> {
        if !self.read {
            return Ok(Vec::new());
        }
        let listed = read(connection, true).await?;
        let new = listed.into_iter().filter(|(at, _)| !self.ids.contains(at));

        live(connection, release, new.collect(), id).await
    }
}
