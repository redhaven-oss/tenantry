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

async fn read(connection: &Connection) -> laravel::Result<Vec<(i64, Entry)>> {
    let listed = connection
        .query(THE_LIST)
        .use_write_connection()
        .select_as::<Listed>()
        .await?;

    Ok(listed.into_iter().map(Into::into).collect())
}

fn of_its_own(connection: &Connection) -> laravel::Result<Option<Connection>> {
    let the_delete_holds_the_write_lock = connection.driver() == Driver::Sqlite;
    if the_delete_holds_the_write_lock {
        return Ok(None);
    }
    let mut config = connection.configuration().clone();
    config.read = None;
    config.max_connections = 1;

    db::manager().connect(config).map(Some)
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
            let listed = read(&connection).await?;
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

const LONGEST_NAMES: [(&str, usize); 3] = [("connection", 64), ("table", 255), ("column", 64)];

pub(crate) fn check_the_names(release: &[Entry]) -> laravel::Result<()> {
    for entry in release {
        let names = [&entry.connection, &entry.table, &entry.column];
        for ((what, limit), name) in LONGEST_NAMES.into_iter().zip(names) {
            let length = name.chars().count();
            if length > limit {
                return Err(Error::LongName {
                    what,
                    name: name.clone(),
                    length,
                    limit,
                }
                .into());
            }
        }
    }

    Ok(())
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
        let name = match entry.connection.as_str() {
            "" => application.name(),
            named => named,
        };
        let column = match connection_of(entry, &application) {
            Some(Ok(connection)) => type_of_the_column(&connection, entry).await,
            Some(Err(error)) => Err(error),
            None => continue,
        };
        match column {
            Ok(Some(_)) => {}
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(
                    "the table `{}` on the connection `{name}` is a tenant table of another \
                     release, and this process couldn't read its columns: {error:#}. A delete of a \
                     tenant reads them again, and fails while they can't be read.",
                    entry.table,
                );
                continue;
            }
        }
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
        self.entry.prefix || takes(driver, &self.type_name, id)
    }
}

pub(crate) fn takes(driver: Driver, type_name: &str, id: &TenantId) -> bool {
    Numbers::of(driver, type_name).is_none_or(|numbers| numbers.take(id.as_str()))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Numbers {
    Whole { min: i128, max: i128 },
    Digits { whole: Option<u32>, unsigned: bool },
}

const EXACT_IN_A_FLOAT: i128 = 1 << 24;

const EXACT_IN_A_DOUBLE: i128 = 1 << 53;

impl Numbers {
    fn of(driver: Driver, type_name: &str) -> Option<Self> {
        let name = type_name.to_ascii_lowercase();
        match driver {
            Driver::Sqlite => Self::of_the_affinity(&name.to_ascii_uppercase()),
            Driver::Postgres => Self::on_postgres(&name),
            Driver::MySql | Driver::MariaDb => Self::on_mysql(&name),
        }
    }

    fn of_the_affinity(name: &str) -> Option<Self> {
        let has = |parts: &[&str]| parts.iter().any(|part| name.contains(part));
        if has(&["INT"]) {
            Some(Self::bits(64, false))
        } else if has(&["CHAR", "CLOB", "TEXT", "BLOB"]) || name.is_empty() {
            None
        } else if has(&["REAL", "FLOA", "DOUB"]) {
            Some(Self::exact(EXACT_IN_A_DOUBLE, None, false))
        } else {
            Some(Self::bits(64, false))
        }
    }

    fn on_postgres(name: &str) -> Option<Self> {
        let (base, args) = Self::parts(name);
        match base {
            "smallint" | "int2" => Some(Self::bits(16, false)),
            "integer" | "int" | "int4" => Some(Self::bits(32, false)),
            "bigint" | "int8" => Some(Self::bits(64, false)),
            "numeric" | "decimal" => Some(Self::digits(&args, None, false)),
            "real" | "float4" => Some(Self::exact(EXACT_IN_A_FLOAT, None, false)),
            "double" | "float8" => Some(Self::exact(EXACT_IN_A_DOUBLE, None, false)),
            _ => None,
        }
    }

    fn on_mysql(name: &str) -> Option<Self> {
        let (base, args) = Self::parts(name);
        let unsigned = name.contains("unsigned");
        let digits = match args[..] {
            [precision, scale] => Some(precision.saturating_sub(scale)),
            _ => None,
        };
        match base {
            "tinyint" => Some(Self::bits(8, unsigned)),
            "smallint" => Some(Self::bits(16, unsigned)),
            "mediumint" => Some(Self::bits(24, unsigned)),
            "int" | "integer" => Some(Self::bits(32, unsigned)),
            "bigint" => Some(Self::bits(64, unsigned)),
            "decimal" | "numeric" | "dec" | "fixed" => {
                Some(Self::digits(&args, Some(10), unsigned))
            }
            "float" => Some(Self::exact(EXACT_IN_A_FLOAT, digits, unsigned)),
            "double" | "real" => Some(Self::exact(EXACT_IN_A_DOUBLE, digits, unsigned)),
            _ => None,
        }
    }

    fn parts(name: &str) -> (&str, Vec<u32>) {
        let base = name.split(['(', ' ']).next().unwrap_or_default();
        let inside = name
            .split_once('(')
            .and_then(|(_, rest)| rest.split_once(')'));
        let args = inside.map_or("", |(args, _)| args).split(',');

        (
            base,
            args.filter_map(|arg| arg.trim().parse().ok()).collect(),
        )
    }

    fn bits(bits: u32, unsigned: bool) -> Self {
        if unsigned {
            Self::Whole {
                min: 0,
                max: (1 << bits) - 1,
            }
        } else {
            Self::Whole {
                min: -(1 << (bits - 1)),
                max: (1 << (bits - 1)) - 1,
            }
        }
    }

    fn digits(args: &[u32], precision: Option<u32>, unsigned: bool) -> Self {
        let precision = args.first().copied().or(precision);
        let scale = args.get(1).copied().unwrap_or_default();
        let whole = precision.map(|precision| precision.saturating_sub(scale));

        Self::Digits { whole, unsigned }
    }

    fn exact(exact: i128, digits: Option<u32>, unsigned: bool) -> Self {
        let in_the_digits = digits.map_or(exact, |digits| 10_i128.pow(digits) - 1);
        let max = exact.min(in_the_digits);
        let min = if unsigned { 0 } else { -max };

        Self::Whole { min, max }
    }

    fn take(&self, id: &str) -> bool {
        let (negative, digits) = id
            .strip_prefix('-')
            .map_or((false, id), |digits| (true, digits));
        let canonical = !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit())
            && (!digits.starts_with('0') || digits == "0" && !negative);
        if !canonical {
            return false;
        }
        match *self {
            Self::Whole { min, max } => id.parse().is_ok_and(|id| (min..=max).contains(&id)),
            Self::Digits { whole, unsigned } => {
                let fits = |whole| digits.len() <= whole as usize || digits == "0";
                !(negative && unsigned) && whole.is_none_or(fits)
            }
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
    let listed = read(&application).await?;
    let marked = listed.iter().map(|(_, entry)| entry).chain(release);
    let marked = marked.filter(|entry| entry.locked_first).cloned().collect();
    let named = listed
        .iter()
        .filter(|(_, entry)| entry.is_named_by(release));
    let named: Vec<i64> = named.map(|(id, _)| *id).collect();
    let live = live(&application, release, listed, id).await?;
    let handled = named.into_iter().chain(live.iter().map(|(id, _)| *id));

    Ok(Seen {
        read: true,
        ids: handled.collect(),
        marked,
        live: live.into_iter().map(|(_, live)| live).collect(),
    })
}

async fn live(
    connection: &Connection,
    release: &[Entry],
    listed: Vec<(i64, Entry)>,
    id: &TenantId,
) -> laravel::Result<Vec<(i64, Live)>> {
    let mut unnamed = Vec::new();
    for (at, entry) in listed {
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
        unnamed.push((at, on, entry));
    }
    let mut live = Vec::new();
    for (at, on, entry) in unnamed {
        if let Some(type_name) = type_of_the_column(&on?, &entry).await? {
            live.push((at, Live { entry, type_name }));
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
        let of_its_own = of_its_own(connection)?;
        let on = of_its_own.as_ref().unwrap_or(connection);
        let live = match read(on).await {
            Ok(listed) => {
                let not_handled = listed.into_iter().filter(|(at, _)| !self.ids.contains(at));
                live(on, release, not_handled.collect(), id).await
            }
            Err(error) => Err(error),
        };
        if let Some(of_its_own) = of_its_own {
            of_its_own.close().await;
        }

        Ok(live?.into_iter().map(|(_, live)| live).collect())
    }
}

#[cfg(test)]
mod tests {
    use laravel::db::Driver;

    use super::Numbers;

    #[expect(
        clippy::unnecessary_wraps,
        reason = "each row of a table compares with `Numbers::of`"
    )]
    fn whole(min: i128, max: i128) -> Option<Numbers> {
        Some(Numbers::Whole { min, max })
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "each row of a table compares with `Numbers::of`"
    )]
    fn digits(whole: Option<u32>, unsigned: bool) -> Option<Numbers> {
        Some(Numbers::Digits { whole, unsigned })
    }

    #[test]
    fn each_integer_type_of_mysql_and_mariadb_has_its_range() {
        for driver in [Driver::MySql, Driver::MariaDb] {
            for (name, numbers) in [
                ("tinyint", whole(-128, 127)),
                ("tinyint(4)", whole(-128, 127)),
                ("tinyint(1)", whole(-128, 127)),
                ("tinyint(3) unsigned", whole(0, 255)),
                ("smallint(6)", whole(-32_768, 32_767)),
                ("smallint unsigned", whole(0, 65_535)),
                ("mediumint", whole(-8_388_608, 8_388_607)),
                ("mediumint(8) unsigned", whole(0, 16_777_215)),
                ("int", whole(-2_147_483_648, 2_147_483_647)),
                ("int(11)", whole(-2_147_483_648, 2_147_483_647)),
                ("integer", whole(-2_147_483_648, 2_147_483_647)),
                ("int(10) unsigned zerofill", whole(0, 4_294_967_295)),
                ("bigint(20)", whole(i64::MIN.into(), i64::MAX.into())),
                ("bigint unsigned", whole(0, u64::MAX.into())),
                ("INT UNSIGNED", whole(0, 4_294_967_295)),
            ] {
                assert_eq!(Numbers::of(driver, name), numbers, "{driver:?} {name}");
            }
        }
    }

    #[test]
    fn each_other_number_type_of_mysql_and_mariadb_has_its_range() {
        for driver in [Driver::MySql, Driver::MariaDb] {
            for (name, numbers) in [
                ("decimal(20,0)", digits(Some(20), false)),
                ("decimal(20,0) unsigned", digits(Some(20), true)),
                ("decimal(10,2)", digits(Some(8), false)),
                ("decimal(5,5)", digits(Some(0), false)),
                ("decimal", digits(Some(10), false)),
                ("decimal(12)", digits(Some(12), false)),
                ("numeric(6,1)", digits(Some(5), false)),
                ("dec(4,0)", digits(Some(4), false)),
                ("fixed(3,0)", digits(Some(3), false)),
                ("float", whole(-16_777_216, 16_777_216)),
                ("float unsigned", whole(0, 16_777_216)),
                ("float(7,4)", whole(-999, 999)),
                ("float(12,0)", whole(-16_777_216, 16_777_216)),
                ("double", whole(-(1 << 53), 1 << 53)),
                ("double(10,2)", whole(-99_999_999, 99_999_999)),
                ("real", whole(-(1 << 53), 1 << 53)),
                ("double precision", whole(-(1 << 53), 1 << 53)),
                ("varchar(255)", None),
                ("char(36)", None),
                ("text", None),
                ("bit(1)", None),
            ] {
                assert_eq!(Numbers::of(driver, name), numbers, "{driver:?} {name}");
            }
        }
    }

    #[test]
    fn each_number_type_of_postgres_has_its_range() {
        for (name, numbers) in [
            ("smallint", whole(-32_768, 32_767)),
            ("int2", whole(-32_768, 32_767)),
            ("integer", whole(-2_147_483_648, 2_147_483_647)),
            ("int", whole(-2_147_483_648, 2_147_483_647)),
            ("int4", whole(-2_147_483_648, 2_147_483_647)),
            ("bigint", whole(i64::MIN.into(), i64::MAX.into())),
            ("int8", whole(i64::MIN.into(), i64::MAX.into())),
            ("numeric", digits(None, false)),
            ("numeric(20,0)", digits(Some(20), false)),
            ("numeric(10,2)", digits(Some(8), false)),
            ("decimal(5)", digits(Some(5), false)),
            ("real", whole(-16_777_216, 16_777_216)),
            ("float4", whole(-16_777_216, 16_777_216)),
            ("double precision", whole(-(1 << 53), 1 << 53)),
            ("float8", whole(-(1 << 53), 1 << 53)),
            ("character varying(255)", None),
            ("text", None),
            ("uuid", None),
            ("money", None),
        ] {
            assert_eq!(Numbers::of(Driver::Postgres, name), numbers, "{name}");
        }
    }

    #[test]
    fn each_affinity_of_sqlite_has_its_range() {
        let integers = whole(i64::MIN.into(), i64::MAX.into());
        for (name, numbers) in [
            ("integer", integers.clone()),
            ("INT", integers.clone()),
            ("bigint", integers.clone()),
            ("tinyint", integers.clone()),
            ("decimal(20,0)", integers.clone()),
            ("numeric", integers.clone()),
            ("boolean", integers.clone()),
            ("real", whole(-(1 << 53), 1 << 53)),
            ("float", whole(-(1 << 53), 1 << 53)),
            ("double precision", whole(-(1 << 53), 1 << 53)),
            ("varchar(255)", None),
            ("character(20)", None),
            ("clob", None),
            ("text", None),
            ("blob", None),
            ("", None),
        ] {
            assert_eq!(Numbers::of(Driver::Sqlite, name), numbers, "{name}");
        }
    }

    #[test]
    fn a_whole_number_type_takes_a_canonical_integer_in_its_range() {
        let tinyint = Numbers::Whole {
            min: -128,
            max: 127,
        };
        for id in ["0", "1", "-1", "127", "-128", "10"] {
            assert!(tinyint.take(id), "{id}");
        }
        for id in [
            "128", "-129", "01", "-0", "+1", "1a", "acme", "", "-", "1-", "00", "-01",
        ] {
            assert!(!tinyint.take(id), "{id}");
        }
        let wide = Numbers::Whole {
            min: 0,
            max: i128::MAX,
        };
        assert!(!wide.take("1234567890123456789012345678901234567890"));
    }

    #[test]
    fn a_decimal_type_takes_a_canonical_integer_with_room_for_its_digits() {
        let five = Numbers::Digits {
            whole: Some(5),
            unsigned: false,
        };
        for id in ["0", "99999", "-99999", "10000", "7"] {
            assert!(five.take(id), "{id}");
        }
        for id in ["100000", "-100000", "01000", "-0", "+5", "acme", "1.5", ""] {
            assert!(!five.take(id), "{id}");
        }
        let unsigned = Numbers::Digits {
            whole: Some(5),
            unsigned: true,
        };
        assert!(unsigned.take("5"));
        assert!(!unsigned.take("-5"));
        let none = Numbers::Digits {
            whole: Some(0),
            unsigned: false,
        };
        assert!(none.take("0"));
        assert!(!none.take("1"));
        let unbounded = Numbers::Digits {
            whole: None,
            unsigned: false,
        };
        assert!(unbounded.take(&"9".repeat(100)));
        assert!(!unbounded.take("0100"));
    }
}
