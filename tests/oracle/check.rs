//! What each step may touch, and the check of it.
//!
//! A step runs as one tenant. It may read, change, create, and delete the rows of that tenant
//! alone. Each row says its tenant: in a tenant table by its tenant column and its tenant keys,
//! and in a tenant's database by the database. Each row that the oracle writes also holds a mark,
//! as `acme|ticket|3`, so a read shows whose rows it got.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[expect(
    clippy::disallowed_types,
    reason = "the oracle reads each row of its own tables, by names that it holds"
)]
use laravel::db::AssertSqlSafe;
use laravel::db::{self, Connection, Row, Values};
use redhaven_tenantry::{TenantId, TenantKey, central, run};

use super::seed::{TENANTS, id};

/// A column that the oracle reads.
#[derive(Clone, Copy)]
pub enum Column {
    Text(&'static str),
    Integer(&'static str),
}

impl Column {
    fn name(self) -> &'static str {
        match self {
            Self::Text(name) | Self::Integer(name) => name,
        }
    }
}

/// A table that the oracle reads: its columns, the columns of each row's key, and the columns whose
/// values name the row's tenant.
pub struct Table {
    pub name: &'static str,
    pub columns: &'static [Column],
    pub key: &'static [usize],
    pub owners: &'static [usize],
}

/// The tables of the central database, in the order that an insert needs.
pub const CENTRAL: &[Table] = &[
    Table {
        name: "oracle_tickets",
        columns: &[
            Column::Text("id"),
            Column::Text("tenant_id"),
            Column::Text("subject"),
            Column::Text("body"),
        ],
        key: &[0],
        owners: &[0, 1, 2, 3],
    },
    Table {
        name: "oracle_labels",
        columns: &[
            Column::Text("id"),
            Column::Text("tenant_id"),
            Column::Text("name"),
        ],
        key: &[0],
        owners: &[0, 1, 2],
    },
    Table {
        name: "oracle_replies",
        columns: &[
            Column::Text("id"),
            Column::Text("tenant_id"),
            Column::Text("ticket_id"),
            Column::Text("body"),
        ],
        key: &[0],
        owners: &[0, 1, 2, 3],
    },
    Table {
        name: "oracle_label_ticket",
        columns: &[Column::Text("label_id"), Column::Text("ticket_id")],
        key: &[0, 1],
        owners: &[0, 1],
    },
    Table {
        name: "oracle_notes",
        columns: &[
            Column::Text("id"),
            Column::Text("tenant_id"),
            Column::Text("notable_type"),
            Column::Text("notable_id"),
            Column::Text("body"),
        ],
        key: &[0],
        owners: &[0, 1, 3, 4],
    },
];

/// The tables of each tenant's database, in the order that an insert needs.
pub const TENANT_DATABASE: &[Table] = &[
    Table {
        name: "oracle_members",
        columns: &[Column::Integer("id"), Column::Text("name")],
        key: &[0],
        owners: &[1],
    },
    Table {
        name: "oracle_documents",
        columns: &[
            Column::Integer("id"),
            Column::Integer("member_id"),
            Column::Text("title"),
        ],
        key: &[0],
        owners: &[2],
    },
];

/// The rows of some tables, by table and key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot(BTreeMap<&'static str, BTreeMap<Vec<String>, Vec<String>>>);

impl Snapshot {
    /// Reads `tables` on `connection`. Run it in `central` for a tenant table.
    pub async fn read(connection: &Connection, tables: &'static [Table]) -> laravel::Result<Self> {
        let mut snapshot = BTreeMap::new();
        for table in tables {
            let columns: Vec<&str> = table.columns.iter().map(|column| column.name()).collect();
            let sql = format!("select {} from {}", columns.join(", "), table.name);
            let rows = connection.query(AssertSqlSafe(sql)).select().await?;
            let mut read = BTreeMap::new();
            for row in rows {
                let values = table
                    .columns
                    .iter()
                    .enumerate()
                    .map(|(index, column)| text(&row, index, *column))
                    .collect::<laravel::Result<Vec<_>>>()?;
                let key = table
                    .key
                    .iter()
                    .map(|&index| values[index].clone())
                    .collect();
                read.insert(key, values);
            }
            snapshot.insert(table.name, read);
        }

        Ok(Self(snapshot))
    }

    /// The tenant tables of the central database.
    pub async fn central() -> laravel::Result<Self> {
        central(async || Self::read(&db::connection("central")?, CENTRAL).await).await
    }

    /// The tables of each tenant's database, by tenant.
    pub async fn databases() -> laravel::Result<BTreeMap<String, Self>> {
        let mut databases = BTreeMap::new();
        for tenant in TENANTS {
            let snapshot = run(id(tenant), async || {
                Self::read(&db::default_connection()?, TENANT_DATABASE).await
            })
            .await?;
            databases.insert(tenant.to_owned(), snapshot);
        }
        Ok(databases)
    }

    /// Writes the rows of `self` back over `tables` on `connection`, as they were.
    pub async fn restore(
        &self,
        connection: &Connection,
        tables: &'static [Table],
    ) -> laravel::Result<()> {
        for table in tables.iter().rev() {
            connection.table(table.name).delete().await?;
        }
        for table in tables {
            for row in self.rows(table.name) {
                let mut values = Values::new();
                for (column, value) in table.columns.iter().zip(row) {
                    values = match column {
                        Column::Text(name) => values.set(name, value.clone()),
                        Column::Integer(name) => values.set(
                            name,
                            value.parse::<i64>().expect("the oracle read a number"),
                        ),
                    };
                }
                connection.table(table.name).insert(values).await?;
            }
        }
        Ok(())
    }

    pub fn rows(&self, table: &str) -> impl Iterator<Item = &Vec<String>> {
        self.0.get(table).into_iter().flat_map(BTreeMap::values)
    }
}

/// Restores the central database and each tenant's database.
pub async fn restore(
    central_rows: &Snapshot,
    databases: &BTreeMap<String, Snapshot>,
) -> laravel::Result<()> {
    central(async || {
        central_rows
            .restore(&db::connection("central")?, CENTRAL)
            .await
    })
    .await?;
    for (tenant, rows) in databases {
        run(id(tenant), async || {
            rows.restore(&db::default_connection()?, TENANT_DATABASE)
                .await
        })
        .await?;
    }
    Ok(())
}

fn text(row: &Row, index: usize, column: Column) -> laravel::Result<String> {
    Ok(match column {
        Column::Text(_) => row.try_get::<Option<String>>(index)?.unwrap_or_default(),
        Column::Integer(_) => row
            .try_get::<Option<i64>>(index)?
            .map_or_default(|value| value.to_string()),
    })
}

fn owners<'r>(table: &Table, row: &'r [String]) -> impl Iterator<Item = &'r str> {
    table.owners.iter().flat_map(|&index| named(&row[index]))
}

/// Each tenant that `value` names: [`mark_owner`] of the whole value, and each tenant of
/// [`TENANTS`] whose mark or key is inside it, in any case. SQL can build one text of the rows of
/// several tenants, as a list or an XML document.
pub fn named(value: &str) -> BTreeSet<&str> {
    let lower = value.to_ascii_lowercase();
    let inside = TENANTS
        .iter()
        .copied()
        .filter(|tenant| holds(&lower, tenant));
    mark_owner(value).into_iter().chain(inside).collect()
}

/// Whether `value` holds the mark of `tenant`, as `acme|`, or a key of it, as `acme.` and a ULID,
/// after a character that no tenant ID holds.
fn holds(value: &str, tenant: &str) -> bool {
    let in_id = |byte: &u8| {
        byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
    };
    let in_ulid = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    value.match_indices(tenant).any(|(at, _)| {
        if value.as_bytes()[..at].last().is_some_and(in_id) {
            return false;
        }
        let rest = &value.as_bytes()[at + tenant.len()..];
        match rest {
            [b'|', ..] => true,
            [b'.', key @ ..] => {
                key.len() >= 26
                    && key[..26].iter().all(in_ulid)
                    && !key.get(26).is_some_and(in_ulid)
            }
            _ => false,
        }
    })
}

/// The tenant that a value names: a mark of the oracle, as `acme|ticket|3`, a tenant key, or the ID
/// of a tenant of [`TENANTS`]. `None` for any other value, and for a number, which a count or an
/// ID of a tenant's database can be.
pub fn mark_owner(value: &str) -> Option<&str> {
    if let Some(tenant) = TENANTS.iter().copied().find(|tenant| *tenant == value) {
        return (!value.bytes().all(|byte| byte.is_ascii_digit())).then_some(tenant);
    }
    if let Some((owner, _)) = value.split_once('|') {
        return TenantId::new(owner).is_ok().then_some(owner);
    }
    value.parse::<TenantKey>().ok()?;
    value.split_once('.').map(|(tenant, _)| tenant)
}

/// What the oracle found wrong with one step.
#[derive(Debug)]
pub struct Leak(pub String);

impl fmt::Display for Leak {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Checks the rows that a step of `tenant` changed: each row that it removed, added, or changed is
/// a row of `tenant` alone, before and after.
pub fn check_writes(
    tables: &'static [Table],
    tenant: &str,
    before: &Snapshot,
    after: &Snapshot,
) -> Result<(), Leak> {
    let empty = BTreeMap::new();
    for table in tables {
        let old = before.0.get(table.name).unwrap_or(&empty);
        let new = after.0.get(table.name).unwrap_or(&empty);
        let others = |row: &[String]| owners(table, row).any(|owner| owner != tenant);
        for (key, row) in old {
            match new.get(key) {
                None if others(row) => {
                    return Err(Leak(format!(
                        "{tenant} deleted a row of another tenant from {}: {row:?}",
                        table.name
                    )));
                }
                Some(changed) if changed != row && (others(row) || others(changed)) => {
                    return Err(Leak(format!(
                        "{tenant} changed a row of {} from {row:?} to {changed:?}",
                        table.name
                    )));
                }
                _ => {}
            }
        }
        for (key, row) in new {
            if !old.contains_key(key) && others(row) {
                return Err(Leak(format!(
                    "{tenant} wrote a row of {} that names another tenant: {row:?}",
                    table.name
                )));
            }
        }
    }

    Ok(())
}

/// Checks the tenants' databases after a step of `tenant`: the other databases are as they were,
/// and each row of `tenant`'s database holds its own marks.
pub fn check_databases(
    tenant: &str,
    before: &BTreeMap<String, Snapshot>,
    after: &BTreeMap<String, Snapshot>,
) -> Result<(), Leak> {
    for (database, old) in before {
        if database != tenant && old != &after[database] {
            return Err(Leak(format!("{tenant} changed the database of {database}")));
        }
    }
    for table in TENANT_DATABASE {
        for row in after[tenant].rows(table.name) {
            if let Some(other) = owners(table, row).find(|owner| *owner != tenant) {
                return Err(Leak(format!(
                    "the database of {tenant} holds a row of {other} in {}: {row:?}",
                    table.name
                )));
            }
        }
    }

    Ok(())
}

/// Checks each value that a step of `tenant` read: no mark, key, or ID of another tenant, whole or
/// inside the value.
pub fn check_reads(tenant: &str, values: &[String]) -> Result<(), Leak> {
    for value in values {
        if let Some(other) = named(value).into_iter().find(|owner| *owner != tenant) {
            return Err(Leak(format!("{tenant} read `{value}`, of {other}")));
        }
    }

    Ok(())
}

/// The text values of `rows`: each column that decodes as text. A number of a tenant's database
/// names no tenant, so the check skips it.
pub fn texts(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .flat_map(|row| {
            (0..row.len()).filter_map(|index| row.try_get::<Option<String>>(index).ok().flatten())
        })
        .collect()
}

/// How the steps of a test ended, for its summary line.
#[derive(Default)]
pub struct Tally {
    pub ran: usize,
    pub stopped: BTreeMap<String, usize>,
    pub refused: usize,
}

impl Tally {
    pub fn add(&mut self, result: &laravel::Result<Vec<String>>) {
        match result {
            Ok(_) => self.ran += 1,
            Err(error) => match error.downcast_ref::<redhaven_tenantry::Error>() {
                Some(error) => {
                    let kind = format!("{error:?}");
                    let kind = kind
                        .split([' ', '{', '('])
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    *self.stopped.entry(kind).or_default() += 1;
                }
                None => self.refused += 1,
            },
        }
    }
}

impl fmt::Display for Tally {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let stopped: usize = self.stopped.values().sum();
        write!(
            formatter,
            "{} ran, {stopped} stopped by Tenantry {:?}, {} refused by the database",
            self.ran, self.stopped, self.refused
        )
    }
}
