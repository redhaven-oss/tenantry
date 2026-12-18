//! Internal to `redhaven-tenantry`, and not for direct use. An application adds `redhaven-tenantry`,
//! and it brings this crate with it.
//!
//! The SQL check of `redhaven-tenantry`. It stops a statement on a tenant table unless the
//! statement filters on the tenant, a statement that names another tenant, and an update that sets
//! the tenant column. In a tenant, it stops a statement that can run SQL from a text too, whatever
//! its text names. It also finds a statement that moves its connection to another database.
//!
//! The crate knows SQL, the tenant tables, and the ID of the current tenant, and nothing else of
//! tenants or of the framework. So the compiler keeps the rest of `redhaven-tenantry` out of it.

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

use std::collections::HashMap;
use std::convert::Infallible;
use std::ops::ControlFlow;
use std::panic::Location;
use std::sync::{Mutex, PoisonError};

use sqlparser::ast::{
    Assignment, AssignmentTarget, BinaryOperator, ConflictTarget, Delete, Expr, FromTable, Ident,
    InTarget, Insert, JoinConstraint, JoinOperator, ObjectName, ObjectNamePart, OnConflict,
    OnConflictAction, OnInsert, Query, Select, SetExpr, SqliteOnConflict, Statement, TableFactor,
    TableObject, TableWithJoins, UnaryOperator, Update, UpdateTableFromKind, Value, ValueWithSpan,
    Visit, Visitor,
};
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect};
use sqlparser::keywords::Keyword;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer, Whitespace, Word};

/// The database whose SQL a statement is written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Driver {
    /// SQLite.
    Sqlite,
    /// PostgreSQL.
    Postgres,
    /// MySQL. After an insert, the code that inserted can read the new row back by its key.
    MySql,
    /// MariaDB, whose SQL is MySQL's.
    MariaDb,
}

/// A table of the application's database whose rows belong to a tenant.
///
/// The tenant's ID is in the `tenant_id` column and the key is the `id` column, unless the table
/// names others:
///
/// ```
/// use redhaven_tenantry_guard::TenantTable;
///
/// TenantTable::new("documents").column("team_id").key("uuid");
/// ```
///
/// A [join table](Self::join) has no tenant column, and a tenant key in each of its keys.
#[derive(Clone, Debug)]
pub struct TenantTable {
    name: String,
    column: String,
    key: String,
    tenant_keys: bool,
    join_keys: Vec<String>,
}

impl TenantTable {
    /// The tenant table `name`, with the tenant column `tenant_id` and the key `id`.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            column: "tenant_id".to_owned(),
            key: "id".to_owned(),
            tenant_keys: false,
            join_keys: Vec::new(),
        }
    }

    /// The join table `name` of a `belongs_to_many` between two tenant models with
    /// [tenant keys](Self::tenant_key). It has no tenant column, and a tenant key in each of the
    /// columns `keys`, as `label_id` and `ticket_id`.
    ///
    /// In a tenant, a read, update, or delete passes by a key of the tenant in one of `keys`, as
    /// `label_id = 'acme.01jf…'`. A key of another tenant in any of them is stopped, and so is a
    /// bound key. An insert writes each of `keys` as a key of the tenant, as text. An update that
    /// sets one of `keys` is stopped.
    ///
    /// ```
    /// use redhaven_tenantry_guard::TenantTable;
    ///
    /// TenantTable::join("label_ticket", ["label_id", "ticket_id"]);
    /// ```
    #[must_use]
    pub fn join<K: Into<String>>(
        name: impl Into<String>,
        keys: impl IntoIterator<Item = K>,
    ) -> Self {
        let mut table = Self::new(name);
        table.join_keys = keys.into_iter().map(Into::into).collect();
        table
    }

    /// Gives the table tenant keys: each key starts with the ID of its tenant and a `.`, as
    /// `acme.01jf3k5f0v8xg1m7c9q2r4t6yw`.
    ///
    /// Then a statement on the table passes by a key of the current tenant alone, as
    /// `id = 'acme.01jf…'`, and a key of another tenant is stopped. A bound key is stopped,
    /// because the SQL doesn't hold its tenant, and so is an update that sets the key. An insert
    /// in a tenant writes the key of each row as text, and the guard checks it too.
    #[must_use]
    pub fn tenant_key(mut self) -> Self {
        self.tenant_keys = true;
        self
    }

    /// Names the column that holds the tenant's ID.
    #[must_use]
    pub fn column(mut self, column: impl Into<String>) -> Self {
        self.column = column.into();
        self
    }

    /// Names the key column, which is the field that the model marks with `#[key]`.
    #[must_use]
    pub fn key(mut self, key: impl Into<String>) -> Self {
        self.key = key.into();
        self
    }

    /// The name of the table.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The column that holds the tenant's ID.
    #[must_use]
    pub fn tenant_column(&self) -> &str {
        &self.column
    }

    /// The tenant keys of a [join table](Self::join). Another table has none.
    #[must_use]
    pub fn join_keys(&self) -> &[String] {
        &self.join_keys
    }

    fn is_join(&self) -> bool {
        !self.join_keys.is_empty()
    }

    fn has_tenant_keys(&self) -> bool {
        self.tenant_keys || self.is_join()
    }

    fn keys(&self) -> impl Iterator<Item = &str> {
        let key = (!self.is_join()).then_some(self.key.as_str());
        key.into_iter()
            .chain(self.join_keys.iter().map(String::as_str))
    }
}

impl From<&str> for TenantTable {
    fn from(name: &str) -> Self {
        Self::new(name)
    }
}

impl From<String> for TenantTable {
    fn from(name: String) -> Self {
        Self::new(name)
    }
}

/// What a statement did wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Violation {
    /// It reads or writes rows of a tenant table without the tenant condition. [`Unscoped`] says
    /// what it has in its place.
    Query(Unscoped),
    /// It compares the tenant column with a literal that isn't the ID of the current tenant as
    /// text, such as the ID of another tenant, or a number. Or it compares the key of a table with
    /// [tenant keys](TenantTable::tenant_key) with a literal that isn't a key of the current
    /// tenant, or inserts such a key, and then [`Stopped::column`] is the key.
    OtherTenant,
    /// It inserts into a tenant table without the tenant column. Or it inserts into a table with
    /// [tenant keys](TenantTable::tenant_key) in a tenant without the key, and then
    /// [`Stopped::column`] is the key.
    Insert,
    /// It sets the tenant column in an update, or in the update of an upsert. That can move rows
    /// to another tenant.
    Move,
    /// It sets the key of a table with [tenant keys](TenantTable::tenant_key) in an update, or in
    /// the update of an upsert. The key names its tenant, so that can move rows to another tenant.
    /// [`Stopped::column`] is the key.
    MoveKey,
    /// It names a tenant table, and the guard can't parse it. Or it inserts the rows of a query
    /// into a table with [tenant keys](TenantTable::tenant_key) in a tenant, and the SQL doesn't
    /// hold their keys.
    ///
    /// Or it can run SQL from a text in a tenant, which can reach each tenant table, as
    /// [`Guard::check`] lists. Then [`Stopped::table`] is the tenant table that its text names, or
    /// else the first tenant table of the guard.
    Unchecked,
}

/// What a statement has in place of the tenant condition of a tenant table. The guard reads it in
/// the conditions of the table's own query, and not in a query inside them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unscoped {
    /// No condition on the tenant column.
    Missing,
    /// A condition on the tenant column, but not `column = value` joined to the rest with `AND`,
    /// such as one under `OR` or `NOT`.
    Loose,
    /// `1 = 1`, which each row meets.
    EachRow,
    /// `0 = 1`, which no row meets. It comes before `1 = 1`.
    NoRow,
    /// The conflict target of an upsert on PostgreSQL or SQLite, without the tenant column. The
    /// upsert updates the row with the same key, which can be a row of another tenant.
    UniqueKey,
    /// Any unique key of the table: an upsert on MySQL or MariaDB updates the row with the same
    /// value of any unique key, and a replace deletes it. That row can be a row of another tenant.
    AnyUniqueKey,
    /// A bound key of a table with [tenant keys](TenantTable::tenant_key), as `id = ?`, or a key
    /// of an insert that isn't text. The SQL doesn't hold its tenant.
    BoundKey,
    /// No condition that compares a key of a [join table](TenantTable::join) with a key of the
    /// tenant, as `label_id = 'acme.01jf…'`. [`Stopped::column`] is the join table's first key.
    MissingKey,
}

/// A statement that the guard stopped: what it did wrong, and to which tenant table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stopped {
    /// What the statement did wrong.
    pub violation: Violation,
    /// The tenant table.
    pub table: String,
    /// The column that the statement compared or set: the tenant column of the table, or its key
    /// for [`Violation::MoveKey`], for [`Violation::OtherTenant`] by a key of another tenant, and
    /// for [`Violation::Insert`] without the key. A [join table](TenantTable::join) has no tenant
    /// column, so there it is one of the keys.
    pub column: String,
}

type Stop<'a> = (Violation, &'a TenantTable, &'a str);

fn stop(violation: Violation, table: &TenantTable) -> Stop<'_> {
    let column = match table.join_keys.first() {
        Some(key) => key,
        None => &table.column,
    };
    (violation, table, column)
}

/// Checks each statement against the tenant tables.
pub struct Guard {
    tables: Vec<TenantTable>,
    closed: Vec<String>,
    mysql_inserts: Mutex<HashMap<&'static Location<'static>, usize>>,
}

impl Guard {
    /// A guard of the tenant tables `tables`.
    #[must_use]
    pub fn new(tables: Vec<TenantTable>) -> Self {
        Self {
            tables,
            closed: Vec::new(),
            mysql_inserts: Mutex::default(),
        }
    }

    /// Closes the table `name`, which [`closed`](Self::closed) then finds in each statement that
    /// reads or writes it. A tenant table stays a tenant table, and isn't closed.
    #[must_use]
    pub fn close(mut self, name: &str) -> Self {
        if !self.tables.iter().any(|table| is(name)(&table.name)) {
            self.closed.push(name.to_owned());
        }
        self
    }

    /// Returns the closed table that `sql` reads or writes, for any tenant and for none. A
    /// statement that changes the schema, such as `create table`, passes. So does a statement
    /// that the guard can't parse, unless its text names a closed table.
    #[must_use]
    pub fn closed(&self, driver: Driver, sql: &str) -> Option<&str> {
        let lowercase = sql.to_ascii_lowercase();
        let named = self
            .closed
            .iter()
            .find(|table| lowercase.contains(&table.to_ascii_lowercase()))?;
        let Some(statements) = parse(driver, sql) else {
            return Some(named);
        };
        let mut uses = Uses(&self.closed);
        statements
            .iter()
            .filter(|statement| !changes_the_schema(statement))
            .find_map(|statement| statement.visit(&mut uses).break_value())
    }

    /// Checks `sql`, which the code at `location` sends to a database of `driver`, as the tenant
    /// with the ID `tenant`. `None` is no tenant.
    ///
    /// A statement that changes the schema passes, such as `alter table`, or `comment on` on
    /// PostgreSQL.
    ///
    /// The guard reads the SQL that the database runs. On MySQL and MariaDB, it reads an `update`
    /// or a `delete` without `low_priority`, `ignore`, and `quick`. These change none of the rows
    /// that it reaches. On MariaDB, it reads the SQL of a `/*M! */` comment, as of a `/*! */` comment. A
    /// `table` of a tenant table in a query is stopped, as in `.. union table projects`, because
    /// it reads each row.
    ///
    /// A condition that compares the tenant column with a literal must name `tenant` as text, such
    /// as `tenant_id = '7'`. A number, such as `tenant_id = 7`, is stopped: MySQL and MariaDB
    /// compare it with a text column as a number, so it matches `07` and `7-b` too. A condition
    /// with a bound value passes, because the SQL doesn't hold the value.
    ///
    /// An update that sets the tenant column is stopped, whatever the value, and so is the update
    /// of an upsert.
    ///
    /// A statement on a table with [tenant keys](TenantTable::tenant_key) and without the tenant
    /// condition passes by a key of `tenant`, as `id = 'acme.01jf…'`. A key of another tenant is
    /// stopped, and so is a key that names no tenant, such as a number. A bound key is stopped, in
    /// a write too, unless MySQL reads back the row that the code at `location` inserted. An
    /// update that sets the key is stopped, whatever the value.
    ///
    /// On such a table, an insert with a `tenant` must write the key of each row as a key of
    /// `tenant`, as `values ('acme.01jf…', ?)`. A key of another tenant is stopped, and so is a
    /// bound key, an insert without the key, and an insert of the rows of a query, whose keys the
    /// SQL doesn't hold. With no tenant, an insert passes as on each tenant table.
    ///
    /// An upsert finds its row by a unique key. It passes when its conflict target holds the tenant
    /// column, or the `where` of its `do update` has the tenant condition. On a table with tenant
    /// keys and with a `tenant`, it passes when its conflict target holds the key too, because the
    /// key of each row is then a key of `tenant`. An upsert on MySQL or MariaDB is stopped, because
    /// it can update the row of any unique key, and so is a replace.
    ///
    /// On SQLite with no tenant, the copy of a rebuild passes: `insert into __temp__t (..) select
    /// .. from t`, with each column from itself, the tenant column among them, and nothing else.
    /// The framework sends it to change the tenant table `t` in a way that SQLite can't make in
    /// place, and then renames `__temp__t` to `t`.
    ///
    /// The guard reads the names in the text of the SQL. SQL that runs SQL from a text can build a
    /// name that the text doesn't hold, as `'projects_' || 'archive'`. So with a `tenant`, a
    /// statement that can run SQL from a text is stopped, whatever its text names, when the guard
    /// has a tenant table:
    ///
    /// - On PostgreSQL, a `do` block, `prepare`, and `execute` of a prepared statement, also in
    ///   `explain` and `create table .. as`. A call of a function that runs a query from a text, or
    ///   reads a table by a name in a text: `query_to_xml`, `table_to_xml`, `cursor_to_xml`,
    ///   `schema_to_xml`, `database_to_xml`, and their `_and_xmlschema` forms, `ts_stat`, `dblink`,
    ///   `dblink_exec`, `dblink_open`, `dblink_send_query`, `crosstab`, `crosstab2`, `crosstab3`,
    ///   `crosstab4`, and `connectby`. And a name in `U&"…"`, which the text spells with escapes.
    /// - On MySQL and MariaDB, `prepare`, `execute`, and a call of `sys.execute_prepared_stmt`.
    ///
    /// The list isn't complete. A function or a procedure of the database that runs SQL from a
    /// text passes, as a PL/pgSQL function with `execute`. The `execute` of a trigger and of a
    /// `grant` passes, because it runs no text. A name `execute` without quotes is stopped, as a
    /// column of that name.
    ///
    /// # Errors
    ///
    /// Returns what the statement did wrong, and the tenant table that it did it to.
    pub fn check(
        &self,
        driver: Driver,
        sql: &str,
        location: &'static Location<'static>,
        tenant: Option<&str>,
    ) -> Result<(), Stopped> {
        let inserts = || {
            self.mysql_inserts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        let created = match driver {
            Driver::MySql => inserts()
                .get(location)
                .and_then(|&table| self.tables.get(table)),
            _ => None,
        };
        match self.inspect(driver, sql, tenant, created) {
            Ok(Some(table)) if driver == Driver::MySql => {
                inserts().insert(location, table);
                Ok(())
            }
            Ok(_) => Ok(()),
            Err((violation, table, column)) => Err(Stopped {
                violation,
                table: table.name.clone(),
                column: column.to_owned(),
            }),
        }
    }

    fn inspect<'a>(
        &'a self,
        driver: Driver,
        sql: &str,
        tenant: Option<&str>,
        created: Option<&'a TenantTable>,
    ) -> Result<Option<usize>, Stop<'a>> {
        let lowercase = sql.to_ascii_lowercase();
        let named = self
            .tables
            .iter()
            .find(|table| lowercase.contains(&table.name.to_ascii_lowercase()));
        if tenant.is_some()
            && let Some(table) = named.or(self.tables.first())
            && runs_sql_from_text(driver, sql)
        {
            return Err(stop(Violation::Unchecked, table));
        }
        let Some(named) = named else {
            return Ok(None);
        };
        let Some(statements) = parse(driver, sql) else {
            return Err(stop(Violation::Unchecked, named));
        };
        if driver == Driver::Sqlite && tenant.is_none() && rebuilds(&self.tables, &statements) {
            return Ok(None);
        }
        let mut checker = Checker {
            tables: &self.tables,
            named,
            created,
            tenant,
            inserted: None,
        };
        match statements.visit(&mut checker) {
            ControlFlow::Break(stopped) => Err(stopped),
            ControlFlow::Continue(()) => Ok(checker.inserted),
        }
    }
}

struct Checker<'a, 't> {
    tables: &'a [TenantTable],
    named: &'a TenantTable,
    created: Option<&'a TenantTable>,
    tenant: Option<&'t str>,
    inserted: Option<usize>,
}

struct Source<'a> {
    name: &'a ObjectName,
    alias: Option<&'a Ident>,
    on: Option<&'a Expr>,
}

impl<'a> Visitor for Checker<'a, '_> {
    type Break = Stop<'a>;

    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<Stop<'a>> {
        match statement {
            Statement::Query(_) | Statement::Pragma { .. } => ControlFlow::Continue(()),
            Statement::Insert(insert) => self.insert(insert),
            Statement::Update(update) => self.update(update),
            Statement::Delete(delete) => self.delete(delete),
            _ if changes_the_schema(statement) => ControlFlow::Continue(()),
            _ => ControlFlow::Break(stop(Violation::Unchecked, self.named)),
        }
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<Stop<'a>> {
        self.scoped(&select.from, select.selection.as_ref(), false)
    }

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<Stop<'a>> {
        let whole = whole_tables(&query.body)
            .into_iter()
            .find_map(|name| self.tables.iter().find(|table| is(name)(&table.name)));
        match whole {
            Some(table) => ControlFlow::Break(stop(Violation::Unchecked, table)),
            None => ControlFlow::Continue(()),
        }
    }
}

fn whole_tables(body: &SetExpr) -> Vec<&str> {
    match body {
        SetExpr::Table(table) => table
            .table_name
            .iter()
            .map(|name| name.value.as_str())
            .collect(),
        SetExpr::SetOperation { left, right, .. } => {
            let mut tables = whole_tables(left);
            tables.extend(whole_tables(right));
            tables
        }
        _ => Vec::new(),
    }
}

impl<'a> Checker<'a, '_> {
    fn insert(&mut self, insert: &Insert) -> ControlFlow<Stop<'a>> {
        let TableObject::TableName(name) = &insert.table else {
            return ControlFlow::Continue(());
        };
        let Some(table) = self.tenant_table(name) else {
            return ControlFlow::Continue(());
        };
        let columns = &insert.columns;
        if !table.is_join()
            && !columns
                .iter()
                .any(|column| last(column).is_some_and(is(&table.column)))
        {
            return ControlFlow::Break(stop(Violation::Insert, table));
        }
        let updates: &[Assignment] = match &insert.on {
            Some(OnInsert::DuplicateKeyUpdate(assignments)) => assignments,
            Some(OnInsert::OnConflict(OnConflict {
                action: OnConflictAction::DoUpdate(update),
                ..
            })) => &update.assignments,
            None | Some(OnInsert::OnConflict(_)) => &[],
            Some(_) => return ControlFlow::Break(stop(Violation::Unchecked, table)),
        };
        if let Some(moved) = moves(updates, table) {
            return ControlFlow::Break(moved);
        }
        let by_key = table.has_tenant_keys() && self.tenant.is_some();
        if by_key {
            for key in table.keys() {
                self.keys(insert, table, key)?;
            }
        }
        self.upsert(insert, name, table, by_key)?;
        self.inserted = self
            .tables
            .iter()
            .position(|other| std::ptr::eq(other, table));

        ControlFlow::Continue(())
    }

    fn keys(&self, insert: &Insert, table: &'a TenantTable, key: &'a str) -> ControlFlow<Stop<'a>> {
        let Some(at) = insert
            .columns
            .iter()
            .position(|column| last(column).is_some_and(is(key)))
        else {
            return ControlFlow::Break((Violation::Insert, table, key));
        };
        let Some(SetExpr::Values(values)) = insert.source.as_deref().map(|source| &*source.body)
        else {
            return ControlFlow::Break(stop(Violation::Unchecked, table));
        };
        for row in &values.rows {
            match row.get(at).and_then(Compared::with) {
                Some(compared) if compared.names_a_key_of_another_tenant(self.tenant) => {
                    return ControlFlow::Break((Violation::OtherTenant, table, key));
                }
                Some(Compared::Id(_)) => {}
                _ => return ControlFlow::Break((Violation::Query(Unscoped::BoundKey), table, key)),
            }
        }

        ControlFlow::Continue(())
    }

    fn upsert(
        &self,
        insert: &Insert,
        name: &ObjectName,
        table: &'a TenantTable,
        by_key: bool,
    ) -> ControlFlow<Stop<'a>> {
        let any_key = ControlFlow::Break(stop(Violation::Query(Unscoped::AnyUniqueKey), table));
        let (target, selection) = match &insert.on {
            _ if insert.replace_into || matches!(insert.or, Some(SqliteOnConflict::Replace)) => {
                return any_key;
            }
            Some(OnInsert::DuplicateKeyUpdate(_)) => return any_key,
            Some(OnInsert::OnConflict(OnConflict {
                conflict_target,
                action: OnConflictAction::DoUpdate(update),
            })) => (conflict_target, update.selection.as_ref()),
            _ => return ControlFlow::Continue(()),
        };
        let source = Source {
            name,
            alias: insert.table_alias.as_ref().map(|alias| &alias.alias),
            on: None,
        };
        let tenants: Vec<Compared<'_>> = conjuncts(selection)
            .filter_map(|condition| compared(condition, &table.column, &source, true))
            .collect();
        if tenants
            .iter()
            .any(|value| value.names_another_tenant(self.tenant))
        {
            return ControlFlow::Break(stop(Violation::OtherTenant, table));
        }
        let holds = |column: &str| {
            matches!(
                target,
                Some(ConflictTarget::Columns { columns, .. })
                    if columns.iter().any(|target| is(column)(&target.value))
            )
        };
        if tenants.is_empty() && !holds(&table.column) && !(by_key && table.keys().any(holds)) {
            return ControlFlow::Break(stop(Violation::Query(Unscoped::UniqueKey), table));
        }

        ControlFlow::Continue(())
    }

    fn update(&self, update: &Update) -> ControlFlow<Stop<'a>> {
        let mut written = Vec::new();
        collect(&update.table, &mut written, &mut 0);
        let moved = written
            .iter()
            .filter_map(|source| self.tenant_table(source.name))
            .find_map(|table| moves(&update.assignments, table));
        if let Some(stopped) = moved {
            return ControlFlow::Break(stopped);
        }
        let tenant_table = written
            .iter()
            .find_map(|source| self.tenant_table(source.name));
        if let Some(table) = tenant_table
            && matches!(update.or, Some(SqliteOnConflict::Replace))
        {
            return ControlFlow::Break(stop(Violation::Query(Unscoped::AnyUniqueKey), table));
        }
        let from = match &update.from {
            Some(
                UpdateTableFromKind::BeforeSet(tables) | UpdateTableFromKind::AfterSet(tables),
            ) => tables.as_slice(),
            None => &[],
        };
        self.scoped(
            std::iter::once(&update.table).chain(from),
            update.selection.as_ref(),
            true,
        )
    }

    fn delete(&self, delete: &Delete) -> ControlFlow<Stop<'a>> {
        let (FromTable::WithFromKeyword(tables) | FromTable::WithoutKeyword(tables)) = &delete.from;
        self.scoped(
            tables.iter().chain(delete.using.iter().flatten()),
            delete.selection.as_ref(),
            true,
        )
    }

    fn scoped<'s>(
        &self,
        from: impl IntoIterator<Item = &'s TableWithJoins>,
        selection: Option<&Expr>,
        write: bool,
    ) -> ControlFlow<Stop<'a>> {
        let mut sources = Vec::new();
        let mut others = 0;
        for table in from {
            collect(table, &mut sources, &mut others);
        }
        let sole = sources.len() + others == 1;
        for source in &sources {
            let Some(table) = self.tenant_table(source.name) else {
                continue;
            };
            let values = |column: &str| -> Vec<Compared<'_>> {
                conjuncts(selection)
                    .chain(conjuncts(source.on))
                    .filter_map(|condition| compared(condition, column, source, sole))
                    .collect()
            };
            if table.is_join() {
                let listed = |column: &str| -> Vec<Compared<'_>> {
                    conjuncts(selection)
                        .chain(conjuncts(source.on))
                        .flat_map(|condition| listed(condition, column, source, sole))
                        .collect()
                };
                let joins_a_tenant_row = table.keys().any(|key| {
                    conjuncts(selection)
                        .chain(conjuncts(source.on))
                        .any(|condition| self.joins(condition, key, source, sole, &sources))
                });
                if !joins_a_tenant_row {
                    self.joined(table, listed)?;
                }
                continue;
            }
            let tenants = values(&table.column);
            if tenants
                .iter()
                .any(|value| value.names_another_tenant(self.tenant))
            {
                return ControlFlow::Break(stop(Violation::OtherTenant, table));
            }
            if !tenants.is_empty() {
                continue;
            }
            let keys = values(&table.key);
            let created = self
                .created
                .is_some_and(|created| std::ptr::eq(created, table));
            if table.tenant_keys && !keys.is_empty() {
                if keys
                    .iter()
                    .any(|key| key.names_a_key_of_another_tenant(self.tenant))
                {
                    return ControlFlow::Break((Violation::OtherTenant, table, &table.key));
                }
                let by_its_text = keys.iter().any(|key| !matches!(key, Compared::Bound));
                if by_its_text || created {
                    continue;
                }
                return ControlFlow::Break(stop(Violation::Query(Unscoped::BoundKey), table));
            }
            if (write || created) && !keys.is_empty() {
                continue;
            }
            let mut found = Found {
                column: &table.column,
                source,
                sole,
                nested: 0,
                named: false,
                constant: None,
            };
            for condition in [selection, source.on].into_iter().flatten() {
                let ControlFlow::Continue(()) = condition.visit(&mut found);
            }
            return ControlFlow::Break(stop(Violation::Query(found.unscoped()), table));
        }

        ControlFlow::Continue(())
    }

    fn joins(
        &self,
        condition: &Expr,
        key: &str,
        source: &Source<'_>,
        sole: bool,
        sources: &[Source<'_>],
    ) -> bool {
        let Expr::BinaryOp {
            left,
            op: BinaryOperator::Eq,
            right,
        } = condition
        else {
            return false;
        };
        let rows_of_a_tenant = |side: &Expr| {
            sources.iter().any(|other| {
                !std::ptr::eq(other, source)
                    && self.tenant_table(other.name).is_some_and(|table| {
                        !table.is_join() && refers(side, &table.key, other, false)
                    })
            })
        };
        [(left, right), (right, left)]
            .into_iter()
            .any(|(side, other)| refers(side, key, source, sole) && rows_of_a_tenant(other))
    }

    fn joined<'e>(
        &self,
        table: &'a TenantTable,
        values: impl Fn(&str) -> Vec<Compared<'e>>,
    ) -> ControlFlow<Stop<'a>> {
        let mut by_key = false;
        let mut bound = None;
        for key in table.keys() {
            for value in values(key) {
                if value.names_a_key_of_another_tenant(self.tenant) {
                    return ControlFlow::Break((Violation::OtherTenant, table, key));
                }
                match value {
                    Compared::Id(_) => by_key = true,
                    _ => bound = bound.or(Some(key)),
                }
            }
        }
        if by_key {
            return ControlFlow::Continue(());
        }
        ControlFlow::Break(match bound {
            Some(key) => (Violation::Query(Unscoped::BoundKey), table, key),
            None => stop(Violation::Query(Unscoped::MissingKey), table),
        })
    }

    fn tenant_table(&self, name: &ObjectName) -> Option<&'a TenantTable> {
        let name = last(name)?;
        self.tables
            .iter()
            .find(|table| table.name.eq_ignore_ascii_case(name))
    }
}

fn dialect(driver: Driver) -> Box<dyn Dialect> {
    match driver {
        Driver::Postgres => Box::new(PostgreSqlDialect {}),
        Driver::MySql | Driver::MariaDb => Box::new(MySqlDialect {}),
        Driver::Sqlite => Box::new(SQLiteDialect {}),
    }
}

/// Whether a statement of `sql` moves its connection to another database: `use` on MySQL and
/// MariaDB, and `attach` on SQLite. The connection keeps that database for its later statements.
/// PostgreSQL has no such statement.
///
/// It reads the first word of each statement, after the comments. On MySQL and MariaDB, it reads
/// the SQL of a `/*! */` comment too, and on MariaDB of a `/*M! */` comment. A word in a string or
/// a name, such as `'use'` or `user_id`, starts no statement. A text that the guard can't read
/// moves the connection when it holds the word.
#[must_use]
pub fn moves_the_connection(driver: Driver, sql: &str) -> bool {
    let (verb, text) = match driver {
        Driver::MySql | Driver::MariaDb => (Keyword::USE, "use"),
        Driver::Sqlite => (Keyword::ATTACH, "attach"),
        Driver::Postgres => return false,
    };
    if !sql.to_ascii_lowercase().contains(text) {
        return false;
    }
    let Some(tokens) = tokens(driver, sql) else {
        return true;
    };
    let mut starts_a_statement = true;
    for token in tokens {
        match token {
            Token::Whitespace(_) => {}
            Token::SemiColon => starts_a_statement = true,
            Token::Word(word) if starts_a_statement && word.keyword == verb => return true,
            _ => starts_a_statement = false,
        }
    }
    false
}

fn tokens(driver: Driver, sql: &str) -> Option<Vec<Token>> {
    let dialect = dialect(driver);
    let tokens = Tokenizer::new(dialect.as_ref(), sql).tokenize().ok()?;
    match driver {
        Driver::MariaDb => with_mariadb_comments_run(dialect.as_ref(), tokens),
        _ => Some(tokens),
    }
}

fn parse(driver: Driver, sql: &str) -> Option<Vec<Statement>> {
    let mut tokens = tokens(driver, sql)?;
    if matches!(driver, Driver::MySql | Driver::MariaDb) {
        tokens = without_modifiers(tokens);
    }
    Parser::new(dialect(driver).as_ref())
        .with_tokens(tokens)
        .parse_statements()
        .ok()
}

const POSTGRES_RUNS_TEXT: &[&str] = &[
    "table_to_xml",
    "table_to_xml_and_xmlschema",
    "query_to_xml",
    "query_to_xml_and_xmlschema",
    "cursor_to_xml",
    "schema_to_xml",
    "schema_to_xml_and_xmlschema",
    "database_to_xml",
    "database_to_xml_and_xmlschema",
    "ts_stat",
    "dblink",
    "dblink_exec",
    "dblink_open",
    "dblink_send_query",
    "crosstab",
    "crosstab2",
    "crosstab3",
    "crosstab4",
    "connectby",
];

fn runs_sql_from_text(driver: Driver, sql: &str) -> bool {
    let functions: &[&str] = match driver {
        Driver::Postgres => POSTGRES_RUNS_TEXT,
        Driver::MySql | Driver::MariaDb => &["execute_prepared_stmt"],
        Driver::Sqlite => return false,
    };
    let Some(tokens) = tokens(driver, sql) else {
        return false;
    };
    let unicode_name = |three: &[Token]| {
        matches!(three, [Token::Word(u), Token::Ampersand, Token::Word(name)]
            if is("u")(&u.value) && name.quote_style.is_some())
    };
    let words: Vec<&Token> = std::iter::once(&Token::SemiColon)
        .chain(
            tokens
                .iter()
                .filter(|token| !matches!(token, Token::Whitespace(_))),
        )
        .chain(std::iter::once(&Token::EOF))
        .collect();
    let runs = |three: &[&Token]| match three {
        [before, Token::Word(word), after] => {
            runs_a_statement(driver, before, word, after)
                || functions.iter().copied().any(is(&word.value))
        }
        _ => false,
    };
    (driver == Driver::Postgres && tokens.windows(3).any(unicode_name))
        || words.windows(3).any(runs)
}

fn runs_a_statement(driver: Driver, before: &Token, word: &Word, after: &Token) -> bool {
    let starts = *before == Token::SemiColon;
    match word.keyword {
        Keyword::DO => starts && driver == Driver::Postgres,
        Keyword::PREPARE => starts,
        Keyword::EXECUTE => !matches!(
            after,
            Token::Word(Word {
                keyword: Keyword::FUNCTION | Keyword::PROCEDURE | Keyword::ON,
                ..
            })
        ),
        _ => false,
    }
}

fn with_mariadb_comments_run(dialect: &dyn Dialect, tokens: Vec<Token>) -> Option<Vec<Token>> {
    let mut run = Vec::with_capacity(tokens.len());
    for token in tokens {
        let hint = match &token {
            Token::Whitespace(Whitespace::MultiLineComment(comment)) => comment
                .strip_prefix(['M', 'm'])
                .filter(|hint| hint.starts_with('!')),
            _ => None,
        };
        match hint {
            Some(hint) => run.extend(
                Tokenizer::new(dialect, &format!("/*{hint}*/"))
                    .tokenize()
                    .ok()?,
            ),
            None => run.push(token),
        }
    }
    Some(run)
}

fn without_modifiers(tokens: Vec<Token>) -> Vec<Token> {
    let mut kept = Vec::with_capacity(tokens.len());
    let mut verb = None;
    for token in tokens {
        match &token {
            Token::Word(word)
                if word.quote_style.is_none()
                    && verb.is_some_and(|verb| modifies(verb, &word.value)) =>
            {
                continue;
            }
            Token::Word(word) => {
                verb = Some(word.keyword)
                    .filter(|keyword| matches!(keyword, Keyword::UPDATE | Keyword::DELETE));
            }
            Token::Whitespace(_) => {}
            _ => verb = None,
        }
        kept.push(token);
    }
    kept
}

fn modifies(verb: Keyword, word: &str) -> bool {
    let modifiers: &[&str] = match verb {
        Keyword::DELETE => &["low_priority", "quick", "ignore"],
        _ => &["low_priority", "ignore"],
    };
    modifiers
        .iter()
        .any(|modifier| word.eq_ignore_ascii_case(modifier))
}

fn changes_the_schema(statement: &Statement) -> bool {
    matches!(
        statement,
        Statement::CreateTable(_)
            | Statement::CreateIndex(_)
            | Statement::AlterTable(_)
            | Statement::Drop { .. }
            | Statement::Comment { .. }
    )
}

fn rebuilds(tables: &[TenantTable], statements: &[Statement]) -> bool {
    use sqlparser::ast::SelectItem;

    let [statement @ Statement::Insert(insert)] = statements else {
        return false;
    };
    let Some(SetExpr::Select(select)) = insert.source.as_deref().map(|source| &*source.body) else {
        return false;
    };
    let [
        TableWithJoins {
            relation: TableFactor::Table { name, .. },
            ..
        },
    ] = select.from.as_slice()
    else {
        return false;
    };
    let mut temporary = name.clone();
    let Some(ObjectNamePart::Identifier(rebuilt)) = temporary.0.last_mut() else {
        return false;
    };
    let Some(table) = tables.iter().find(|table| is(&table.name)(&rebuilt.value)) else {
        return false;
    };
    rebuilt.value.insert_str(0, "__temp__");
    let each_column_from_itself = insert.columns.iter().zip(&select.projection).all(|pair| {
        matches!(pair, (column, SelectItem::UnnamedExpr(Expr::Identifier(copied)))
            if column.0 == [ObjectNamePart::Identifier(copied.clone())])
    });
    let columns: Vec<String> = insert.columns.iter().map(ToString::to_string).collect();
    let columns = columns.join(", ");
    let copy = format!("INSERT INTO {temporary} ({columns}) SELECT {columns} FROM {name}");

    each_column_from_itself
        && insert
            .columns
            .iter()
            .any(|column| last(column).is_some_and(is(&table.column)))
        && statement.to_string() == copy
}

struct Uses<'a>(&'a [String]);

impl<'a> Visitor for Uses<'a> {
    type Break = &'a str;

    fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<&'a str> {
        let used = last(relation).and_then(|name| self.0.iter().find(|table| is(name)(table)));
        match used {
            Some(table) => ControlFlow::Break(table),
            None => ControlFlow::Continue(()),
        }
    }

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<&'a str> {
        let used = whole_tables(&query.body)
            .into_iter()
            .find_map(|name| self.0.iter().find(|table| is(name)(table)));
        match used {
            Some(table) => ControlFlow::Break(table),
            None => ControlFlow::Continue(()),
        }
    }
}

struct Found<'s> {
    column: &'s str,
    source: &'s Source<'s>,
    sole: bool,
    nested: usize,
    named: bool,
    constant: Option<Unscoped>,
}

impl Found<'_> {
    fn unscoped(&self) -> Unscoped {
        let named = if self.named {
            Unscoped::Loose
        } else {
            Unscoped::Missing
        };
        self.constant.unwrap_or(named)
    }
}

impl Visitor for Found<'_> {
    type Break = Infallible;

    fn pre_visit_query(&mut self, _query: &Query) -> ControlFlow<Infallible> {
        self.nested += 1;
        ControlFlow::Continue(())
    }

    fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<Infallible> {
        self.nested -= 1;
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Infallible> {
        if self.nested == 0 {
            self.named |= refers(expr, self.column, self.source, self.sole);
            match numbers(expr) {
                Some(("1", "1")) => self.constant = self.constant.or(Some(Unscoped::EachRow)),
                Some(("0", "1")) => self.constant = Some(Unscoped::NoRow),
                _ => {}
            }
        }
        ControlFlow::Continue(())
    }
}

fn numbers(expr: &Expr) -> Option<(&str, &str)> {
    let Expr::BinaryOp {
        left,
        op: BinaryOperator::Eq,
        right,
    } = expr
    else {
        return None;
    };
    Some((number(left)?, number(right)?))
}

fn number(expr: &Expr) -> Option<&str> {
    match expr {
        Expr::Value(ValueWithSpan {
            value: Value::Number(number, _),
            ..
        }) => Some(number),
        _ => None,
    }
}

fn collect<'a>(table: &'a TableWithJoins, sources: &mut Vec<Source<'a>>, others: &mut usize) {
    let mut add = |factor: &'a TableFactor, on| match factor {
        TableFactor::Table { name, alias, .. } => sources.push(Source {
            name,
            alias: alias.as_ref().map(|alias| &alias.name),
            on,
        }),
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => collect(table_with_joins, sources, others),
        _ => *others += 1,
    };
    add(&table.relation, None);
    for join in &table.joins {
        let on = match &join.join_operator {
            JoinOperator::Join(JoinConstraint::On(on))
            | JoinOperator::Inner(JoinConstraint::On(on))
            | JoinOperator::Left(JoinConstraint::On(on))
            | JoinOperator::LeftOuter(JoinConstraint::On(on)) => Some(on),
            _ => None,
        };
        add(&join.relation, on);
    }
}

fn moves<'a>(assignments: &[Assignment], table: &'a TenantTable) -> Option<Stop<'a>> {
    if !table.is_join() && sets(assignments, &table.column) {
        return Some(stop(Violation::Move, table));
    }
    if !table.has_tenant_keys() {
        return None;
    }
    table
        .keys()
        .find(|key| sets(assignments, key))
        .map(|key| (Violation::MoveKey, table, key))
}

fn sets(assignments: &[Assignment], column: &str) -> bool {
    assignments
        .iter()
        .flat_map(|assignment| match &assignment.target {
            AssignmentTarget::ColumnName(column) => std::slice::from_ref(column),
            AssignmentTarget::Tuple(columns) => columns.as_slice(),
        })
        .any(|target| last(target).is_none_or(is(column)))
}

fn conjuncts<'a>(expr: Option<&'a Expr>) -> Box<dyn Iterator<Item = &'a Expr> + 'a> {
    match expr {
        None => Box::new(std::iter::empty()),
        Some(Expr::Nested(inner)) => conjuncts(Some(inner)),
        Some(Expr::BinaryOp {
            left,
            op: BinaryOperator::And,
            right,
        }) => Box::new(conjuncts(Some(left)).chain(conjuncts(Some(right)))),
        Some(expr) => Box::new(std::iter::once(expr)),
    }
}

fn listed<'e>(
    condition: &'e Expr,
    column: &str,
    source: &Source<'_>,
    sole: bool,
) -> Vec<Compared<'e>> {
    match condition {
        Expr::In {
            expr,
            target: InTarget::List(list),
            negated: false,
            ..
        } if refers(expr, column, source, sole) => list
            .iter()
            .map(|value| Compared::with(value).unwrap_or(Compared::Other))
            .collect(),
        _ => compared(condition, column, source, sole)
            .into_iter()
            .collect(),
    }
}

fn compared<'e>(
    condition: &'e Expr,
    column: &str,
    source: &Source<'_>,
    sole: bool,
) -> Option<Compared<'e>> {
    let Expr::BinaryOp {
        left,
        op: BinaryOperator::Eq,
        right,
    } = condition
    else {
        return None;
    };
    [(left, right), (right, left)]
        .into_iter()
        .filter(|(side, _)| refers(side, column, source, sole))
        .find_map(|(_, value)| Compared::with(value))
}

enum Compared<'e> {
    Bound,
    Id(&'e str),
    Other,
}

impl<'e> Compared<'e> {
    fn with(value: &'e Expr) -> Option<Self> {
        match value {
            Expr::Value(literal) => Some(match &literal.value {
                Value::Placeholder(_) => Self::Bound,
                Value::SingleQuotedString(text) => Self::Id(text),
                _ => Self::Other,
            }),
            Expr::UnaryOp {
                op: UnaryOperator::Minus,
                expr,
            } => match &**expr {
                Expr::Value(ValueWithSpan {
                    value: Value::Number(..),
                    ..
                }) => Some(Self::Other),
                _ => None,
            },
            _ => None,
        }
    }

    fn names_another_tenant(&self, tenant: Option<&str>) -> bool {
        match self {
            Self::Bound => false,
            Self::Id(text) => tenant != Some(text),
            Self::Other => true,
        }
    }

    fn names_a_key_of_another_tenant(&self, tenant: Option<&str>) -> bool {
        match self {
            Self::Bound => false,
            Self::Id(key) => key
                .split_once(KEY_SEPARATOR)
                .is_none_or(|(of, _)| tenant != Some(of)),
            Self::Other => true,
        }
    }
}

const KEY_SEPARATOR: char = '.';

fn refers(expr: &Expr, column: &str, source: &Source<'_>, sole: bool) -> bool {
    let (qualifiers, name) = match expr {
        Expr::Identifier(name) => (&[][..], name),
        Expr::CompoundIdentifier(idents) => match idents.split_last() {
            Some((name, qualifiers)) => (qualifiers, name),
            None => return false,
        },
        _ => return false,
    };
    if !name.value.eq_ignore_ascii_case(column) {
        return false;
    }
    match (qualifiers, source.alias) {
        ([], _) => sole,
        ([qualifier], Some(alias)) => qualifier.value.eq_ignore_ascii_case(&alias.value),
        (_, Some(_)) => false,
        (qualifiers, None) => {
            let table: Vec<&str> = source.name.0.iter().filter_map(part).collect();
            table.len() == source.name.0.len()
                && table.len() >= qualifiers.len()
                && table
                    .iter()
                    .rev()
                    .zip(qualifiers.iter().rev())
                    .all(|(table, qualifier)| table.eq_ignore_ascii_case(&qualifier.value))
        }
    }
}

fn last(name: &ObjectName) -> Option<&str> {
    name.0.last().and_then(part)
}

fn part(part: &ObjectNamePart) -> Option<&str> {
    match part {
        ObjectNamePart::Identifier(ident) => Some(&ident.value),
        ObjectNamePart::Function(_) => None,
    }
}

fn is(expected: &str) -> impl Fn(&str) -> bool + '_ {
    move |name| name.eq_ignore_ascii_case(expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRIVERS: [Driver; 4] = [
        Driver::Sqlite,
        Driver::Postgres,
        Driver::MySql,
        Driver::MariaDb,
    ];

    fn renamed() -> Guard {
        let projects = TenantTable::new("projects").column("team_id").key("uuid");
        Guard::new(vec![projects])
    }

    fn stopped(driver: Driver, sql: &str) -> bool {
        let stopped = Guard::new(vec!["projects".into()])
            .inspect(driver, sql, Some("1"), None)
            .is_err();
        let sql = sql
            .replace("tenant_id", "team_id")
            .replace("`id`", "`uuid`")
            .replace(r#""id""#, r#""uuid""#);
        assert_eq!(
            renamed().inspect(driver, &sql, Some("1"), None).is_err(),
            stopped,
            "{sql}"
        );
        stopped
    }

    #[test]
    fn statements_that_filter_on_the_tenant_pass() {
        for (driver, sql) in [
            (
                Driver::Sqlite,
                "select `projects`.* from `projects` where `projects`.`tenant_id` = ?",
            ),
            (
                Driver::Sqlite,
                "select * from projects where name = ? and (tenant_id = ? and id > ?)",
            ),
            (
                Driver::Postgres,
                r#"select * from "public"."projects" where "projects"."tenant_id" = $1"#,
            ),
            (
                Driver::Postgres,
                r#"select * from "projects" as "p" where $1 = "p"."tenant_id""#,
            ),
            (
                Driver::MySql,
                "update `projects` set `name` = ? where `projects`.`tenant_id` = ? and `name` = ?",
            ),
            (
                Driver::MySql,
                "delete from `projects` where `tenant_id` = ?",
            ),
            (
                Driver::Postgres,
                r#"insert into "projects" ("tenant_id", "name") values ($1, $2)"#,
            ),
            (
                Driver::Postgres,
                r#"select * from "users" inner join "projects" on "projects"."user_id" = "users"."id" and "projects"."tenant_id" = $1"#,
            ),
            (
                Driver::Sqlite,
                "select * from users where exists (select * from projects where projects.user_id = users.id and projects.tenant_id = ?)",
            ),
        ] {
            assert!(!stopped(driver, sql), "{sql}");
        }
    }

    #[test]
    fn statements_that_leave_out_the_tenant_are_stopped() {
        for (driver, sql) in [
            (Driver::Sqlite, "select * from `projects`"),
            (
                Driver::Sqlite,
                "select * from `projects` where `projects`.`id` = ?",
            ),
            (
                Driver::Postgres,
                r#"select * from "projects" where "tenant_id" = $1 or "name" = $2"#,
            ),
            (
                Driver::Postgres,
                r#"select * from "projects" where "tenant_id" = "user_id""#,
            ),
            (
                Driver::Postgres,
                r#"select * from "projects" as "p" where "projects"."tenant_id" = $1"#,
            ),
            (
                Driver::MySql,
                "update `projects` set `name` = ? where `name` = ?",
            ),
            (Driver::MySql, "delete from `projects`"),
            (
                Driver::Postgres,
                r#"insert into "projects" ("name") values ($1)"#,
            ),
            (Driver::Postgres, r#"truncate table "projects""#),
            (
                Driver::Sqlite,
                "select * from users inner join projects on projects.user_id = users.id",
            ),
            (
                Driver::Sqlite,
                "select * from users where exists (select * from projects where projects.user_id = users.id)",
            ),
            (
                Driver::Postgres,
                r#"select * from "users" union select * from "projects""#,
            ),
            (Driver::Sqlite, "this is not sql about projects"),
        ] {
            assert!(stopped(driver, sql), "{sql}");
        }
    }

    #[test]
    fn a_write_to_one_row_by_its_key_passes() {
        assert!(!stopped(
            Driver::Sqlite,
            "update `projects` set `name` = ? where `projects`.`id` = ?"
        ));
        assert!(!stopped(
            Driver::Postgres,
            r#"delete from "projects" where "projects"."id" = $1"#
        ));
    }

    #[test]
    fn an_update_that_sets_the_tenant_column_is_stopped() {
        for (driver, sql) in [
            (
                Driver::Postgres,
                r#"update "projects" set "tenant_id" = $1 where "projects"."tenant_id" = '1'"#,
            ),
            (
                Driver::Sqlite,
                "update `projects` set `tenant_id` = '1' where `projects`.`tenant_id` = '1'",
            ),
            (
                Driver::Sqlite,
                "update projects set name = ?, tenant_id = '2' where tenant_id = '1'",
            ),
            (
                Driver::MySql,
                "update `projects` set `tenant_id` = ? where `projects`.`id` = ?",
            ),
            (
                Driver::MySql,
                "update `projects` set `tenant_id` = ? where `name` = ?",
            ),
            (
                Driver::MySql,
                "update `projects` as `p` set `p`.`tenant_id` = ? where `p`.`tenant_id` = '1'",
            ),
            (
                Driver::MariaDb,
                "update `users` inner join `projects` on `projects`.`user_id` = `users`.`id` and `projects`.`tenant_id` = '1' set `projects`.`tenant_id` = ?",
            ),
            (
                Driver::Postgres,
                r#"update "projects" set ("name", "tenant_id") = ($1, $2) where "tenant_id" = '1'"#,
            ),
            (
                Driver::Sqlite,
                "with moved as (select 1) update projects set tenant_id = ? where tenant_id = '1'",
            ),
            (
                Driver::Postgres,
                r#"insert into "projects" ("id", "tenant_id") values ($1, $2) on conflict ("id") do update set "tenant_id" = "excluded"."tenant_id""#,
            ),
            (
                Driver::MySql,
                "insert into `projects` (`id`, `tenant_id`) values (?, ?) as `excluded` on duplicate key update `tenant_id` = `excluded`.`tenant_id`",
            ),
            (
                Driver::MariaDb,
                "insert into `projects` (`id`, `tenant_id`) values (?, ?) on duplicate key update `name` = ?, `tenant_id` = values(`tenant_id`)",
            ),
        ] {
            assert!(stopped(driver, sql), "{sql}");
            let stopped = violation(driver, Some("1"), sql);
            assert_eq!(stopped, Some(Violation::Move), "{sql}");
        }
        let shouted = "update projects set TENANT_ID = ? where tenant_id = '1'";
        let stopped = violation(Driver::MySql, Some("1"), shouted);
        assert_eq!(stopped, Some(Violation::Move));
        let comma =
            "update users, projects set projects.tenant_id = ? where projects.tenant_id = '1'";
        let stopped = violation(Driver::MySql, Some("1"), comma);
        assert_eq!(stopped, Some(Violation::Unchecked));
    }

    #[test]
    fn an_update_that_leaves_the_tenant_column_passes() {
        for (driver, sql) in [
            (
                Driver::Sqlite,
                "update projects set name = tenant_id where tenant_id = '1'",
            ),
            (
                Driver::Sqlite,
                "update users set tenant_id = ? where id in (select user_id from projects where tenant_id = '1')",
            ),
            (
                Driver::Postgres,
                r#"update "users" set "tenant_id" = "projects"."tenant_id" from "projects" where "projects"."user_id" = "users"."id" and "projects"."tenant_id" = '1'"#,
            ),
            (
                Driver::Postgres,
                r#"insert into "projects" ("id", "tenant_id", "name") values ($1, $2, $3) on conflict ("tenant_id", "id") do update set "name" = "excluded"."name""#,
            ),
            (
                Driver::Postgres,
                r#"insert into "projects" ("id", "tenant_id") values ($1, $2) on conflict do nothing"#,
            ),
            (
                Driver::Sqlite,
                "insert into projects (id, tenant_id, name) values (?, ?, ?) on conflict (id) do update set name = excluded.name where projects.tenant_id = '1'",
            ),
        ] {
            assert!(!stopped(driver, sql), "{sql}");
        }
    }

    #[test]
    fn an_upsert_by_a_unique_key_without_the_tenant_column_is_stopped() {
        let insert = "insert into projects (id, tenant_id, name) values (7, '1', 'Raw')";
        let upsert = format!("{insert} on conflict (id) do update set name = excluded.name");
        let quoted = r#"insert into "projects" ("id", "tenant_id", "name") values ($1, $2, $3)"#;
        for (driver, sql, unscoped) in [
            (Driver::Sqlite, upsert.clone(), Unscoped::UniqueKey),
            (
                Driver::Postgres,
                format!(
                    r#"{quoted} on conflict ("id") do update set "name" = "excluded"."name""#
                ),
                Unscoped::UniqueKey,
            ),
            (
                Driver::Sqlite,
                format!("{insert} on conflict do update set name = excluded.name"),
                Unscoped::UniqueKey,
            ),
            (
                Driver::Postgres,
                format!(
                    "{insert} on conflict on constraint projects_pkey do update set name = excluded.name"
                ),
                Unscoped::UniqueKey,
            ),
            (
                Driver::Postgres,
                format!("{upsert} where excluded.tenant_id = '1'"),
                Unscoped::UniqueKey,
            ),
            (
                Driver::Sqlite,
                format!("{upsert} where projects.tenant_id = '1' or projects.name = 'Alpha'"),
                Unscoped::UniqueKey,
            ),
            (
                Driver::Postgres,
                "insert into projects as p (id, tenant_id, name) values ($1, $2, $3) on conflict (id) do update set name = excluded.name where projects.tenant_id = '1'".to_owned(),
                Unscoped::UniqueKey,
            ),
            (
                Driver::MySql,
                "insert into `projects` (`id`, `tenant_id`, `name`) values (?, ?, ?) as `excluded` on duplicate key update `name` = `excluded`.`name`".to_owned(),
                Unscoped::AnyUniqueKey,
            ),
            (
                Driver::MariaDb,
                "insert into `projects` (`id`, `tenant_id`, `name`) values (?, ?, ?) on duplicate key update `name` = values(`name`)".to_owned(),
                Unscoped::AnyUniqueKey,
            ),
            (
                Driver::MySql,
                insert.replacen("insert", "replace", 1),
                Unscoped::AnyUniqueKey,
            ),
            (
                Driver::Sqlite,
                insert.replacen("insert", "insert or replace", 1),
                Unscoped::AnyUniqueKey,
            ),
            (
                Driver::Sqlite,
                insert.replacen("insert", "replace", 1),
                Unscoped::AnyUniqueKey,
            ),
            (
                Driver::Sqlite,
                "update or replace projects set id = ? where tenant_id = '1'".to_owned(),
                Unscoped::AnyUniqueKey,
            ),
        ] {
            assert!(stopped(driver, &sql), "{sql}");
            let stopped = violation(driver, Some("1"), &sql);
            assert_eq!(stopped, Some(Violation::Query(unscoped)), "{sql}");
        }
        for (driver, condition) in [
            (Driver::Postgres, "projects.tenant_id = '2'"),
            (Driver::Sqlite, "tenant_id = 1 and projects.tenant_id = '1'"),
        ] {
            let sql = format!("{upsert} where {condition}");
            let stopped = violation(driver, Some("1"), &sql);
            assert_eq!(stopped, Some(Violation::OtherTenant), "{sql}");
        }
    }

    #[test]
    fn an_upsert_that_reaches_only_the_rows_of_the_tenant_passes() {
        let insert =
            "insert into projects (id, tenant_id, slug, name) values (7, '1', 'roadmap', 'Raw')";
        let upsert = format!("{insert} on conflict (id) do update set name = excluded.name");
        for (driver, sql) in [
            (
                Driver::Sqlite,
                format!("{insert} on conflict (slug, tenant_id) do update set name = excluded.name"),
            ),
            (
                Driver::Postgres,
                format!("{upsert} where projects.tenant_id = '1' and projects.name <> 'Alpha'"),
            ),
            (Driver::Sqlite, format!("{upsert} where tenant_id = '1'")),
            (
                Driver::Postgres,
                r#"insert into "projects" as "p" ("id", "tenant_id", "name") values ($1, $2, $3) on conflict ("id") do update set "name" = "excluded"."name" where "p"."tenant_id" = $4"#.to_owned(),
            ),
            (
                Driver::Sqlite,
                format!("{insert} on conflict (id) do nothing"),
            ),
            (Driver::MySql, insert.replacen("insert", "insert ignore", 1)),
            (
                Driver::Sqlite,
                insert.replacen("insert", "insert or ignore", 1),
            ),
            (
                Driver::Sqlite,
                "update or ignore projects set name = ? where tenant_id = '1'".to_owned(),
            ),
            (
                Driver::MySql,
                "insert into users (id, name) select user_id, name from projects where tenant_id = '1' on duplicate key update name = values(name)".to_owned(),
            ),
            (
                Driver::MySql,
                "replace into users (id, name) select user_id, name from projects where tenant_id = '1'".to_owned(),
            ),
            (
                Driver::Sqlite,
                "update or replace users set id = ? where id in (select user_id from projects where tenant_id = '1')".to_owned(),
            ),
        ] {
            assert!(!stopped(driver, &sql), "{sql}");
        }
    }

    #[test]
    fn only_the_row_that_was_created_is_read_back_by_its_key() {
        let guard = Guard::new(vec!["projects".into(), "tasks".into()]);
        let created = |table: usize, sql| {
            guard.inspect(Driver::MySql, sql, Some("1"), Some(&guard.tables[table]))
        };
        let insert = "insert into `tasks` (`tenant_id`, `name`) values (?, ?)";
        let read = "select `projects`.* from `projects` where `projects`.`id` = ? limit 1";

        assert!(matches!(
            guard.inspect(Driver::MySql, insert, Some("1"), None),
            Ok(Some(1))
        ));
        assert!(guard.inspect(Driver::MySql, read, Some("1"), None).is_err());
        assert!(matches!(created(0, read), Ok(None)));
        assert!(created(1, read).is_err());
        for sql in [
            "select * from `projects`",
            "select * from `projects` where `id` > ?",
            "select * from `projects` where `id` = ? union select * from `projects`",
            "select * from `projects` where `id` = ? or `id` = ?",
        ] {
            assert!(created(0, sql).is_err(), "{sql}");
        }
    }

    #[test]
    fn a_table_with_its_own_columns_ignores_the_default_names() {
        for sql in [
            "select * from projects where tenant_id = ?",
            "update projects set name = ? where id = ?",
            "insert into projects (tenant_id, name) values (?, ?)",
        ] {
            assert!(
                renamed()
                    .inspect(Driver::Sqlite, sql, Some("1"), None)
                    .is_err(),
                "{sql}"
            );
        }
    }

    #[test]
    fn statements_on_other_tables_and_schema_changes_pass() {
        for sql in [
            "select * from users",
            "delete from users",
            "not sql at all",
            "create table projects (id integer primary key, tenant_id integer not null)",
            "alter table projects add column archived_at text",
            "create index projects_tenant_id_index on projects (tenant_id)",
            "drop table projects",
        ] {
            assert!(!stopped(Driver::Sqlite, sql), "{sql}");
        }
    }

    #[test]
    fn a_comment_on_postgres_passes_as_a_schema_change() {
        let closed = Guard::new(Vec::new()).close("projects");
        for sql in [
            r#"comment on column "projects"."name" is null"#,
            r#"comment on column "public"."projects"."code" is E'Each project''s \\ code'"#,
            r#"comment on table "projects" is E'The projects of each tenant'"#,
        ] {
            for tenant in [Some("1"), None] {
                assert_eq!(violation(Driver::Postgres, tenant, sql), None, "{sql}");
            }
            assert_eq!(closed.closed(Driver::Postgres, sql), None, "{sql}");
        }

        let then = r#"comment on table "projects" is null; delete from "projects""#;
        let stopped = violation(Driver::Postgres, None, then);
        assert_eq!(stopped, Some(Violation::Query(Unscoped::Missing)));
    }

    #[test]
    fn a_statement_that_the_guard_cant_read_stays_unchecked() {
        for (driver, sql) in [
            (Driver::Sqlite, "comment on table projects is 'x'"),
            (Driver::MySql, "comment on table `projects` is 'x'"),
            (Driver::MariaDb, "comment on table `projects` is 'x'"),
            (
                Driver::MySql,
                "alter table `projects` comment = 'The projects of each tenant'",
            ),
            (
                Driver::Postgres,
                r#"alter sequence "projects_id_seq" as bigint"#,
            ),
            (
                Driver::Postgres,
                r#"alter sequence "projects_id_seq" restart with 100"#,
            ),
            (Driver::Postgres, r#"truncate table "projects""#),
        ] {
            for tenant in [Some("1"), None] {
                let stopped = violation(driver, tenant, sql);
                assert_eq!(stopped, Some(Violation::Unchecked), "{sql}");
            }
        }
    }

    const REBUILD: &str = "insert into `main`.`__temp__projects` (`id`, `tenant_id`, `name`) \
                           select `id`, `tenant_id`, `name` from `main`.`projects`";

    fn rebuilt() -> Guard {
        let documents = TenantTable::new("documents").column("team_id").key("uuid");
        let boards = TenantTable::new("boards").tenant_key();
        Guard::new(vec!["projects".into(), documents, boards])
    }

    #[test]
    fn the_copy_of_a_sqlite_rebuild_passes_with_no_tenant() {
        let boards = "insert into __temp__boards (id, tenant_id) select id, tenant_id from boards";
        for sql in [
            REBUILD,
            "insert into __temp__projects (tenant_id) select tenant_id from projects",
            r#"INSERT INTO "__temp__Projects" ("tenant_id") SELECT "tenant_id" FROM "Projects""#,
            "insert into __temp__documents (uuid, team_id) select uuid, team_id from documents",
            boards,
        ] {
            let passed = rebuilt()
                .inspect(Driver::Sqlite, sql, None, None)
                .is_ok_and(|inserted| inserted.is_none());
            assert!(passed, "{sql}");
        }

        let in_a_tenant = violation(Driver::Sqlite, Some("1"), REBUILD);
        assert_eq!(in_a_tenant, Some(Violation::Query(Unscoped::Missing)));
        let guard = rebuilt();
        let in_a_tenant = guard.inspect(Driver::Sqlite, boards, Some("acme"), None);
        let stopped = in_a_tenant.err().map(|(violation, ..)| violation);
        assert_eq!(stopped, Some(Violation::Query(Unscoped::Missing)));
        let unquoted = REBUILD.replace('`', "");
        for driver in [Driver::Postgres, Driver::MySql, Driver::MariaDb] {
            let stopped = violation(driver, None, &unquoted);
            assert_eq!(
                stopped,
                Some(Violation::Query(Unscoped::Missing)),
                "{driver:?}"
            );
        }
    }

    #[test]
    fn a_copy_that_isnt_the_copy_of_a_rebuild_is_stopped_with_no_tenant() {
        let copy = |target: &str, columns: &str, rest: &str| {
            format!("insert into {target} ({columns}) select {columns} from projects{rest}")
        };
        let into = |target| copy(target, "id, tenant_id", "");
        let then = |rest| copy("__temp__projects", "id, tenant_id", rest);
        let copies = [
            into("archive"),
            into("__temp__tasks"),
            into("__temp__projects_archive"),
            into("__TEMP__projects"),
            into("other.__temp__projects"),
            into("main.__temp__projects"),
            copy("__temp__projects", "id, name", ""),
            copy("__temp__projects", "id, tenant_id, CURRENT_TIMESTAMP", ""),
            then(" where name = 'a'"),
            then(" as p"),
            then(", users"),
            then(" inner join users on users.id = 1"),
            then(" group by id, tenant_id"),
            then(" order by id limit 1"),
            then(" returning *"),
            then(" union select id, tenant_id from projects"),
            then("; delete from projects"),
            format!("with t as (select 1) {}", into("__temp__projects")),
        ];
        let others = [
            "insert or replace into __temp__projects (id, tenant_id) select id, tenant_id from projects",
            "insert into __temp__projects (id, tenant_id) select distinct id, tenant_id from projects",
            "insert into __temp__projects (id, tenant_id) select tenant_id, id from projects",
            "insert into __temp__projects (id, tenant_id) select id, name from projects",
            "insert into __temp__projects (id, tenant_id) select id, '2' from projects",
            "insert into __temp__projects (id, tenant_id, name) select id, tenant_id from projects",
            "insert into __temp__projects (id, tenant_id) select id, tenant_id, name from projects",
            "insert into __temp__projects (id, tenant_id) select id, tenant_id as tenant_id from projects",
            "insert into __temp__projects (id, tenant_id) select projects.id, projects.tenant_id from projects",
            "insert into __temp__projects (id, tenant_id) select id, tenant_id from (select * from projects)",
            "insert into __temp__projects select * from projects",
            "insert into __temp__documents (uuid, tenant_id) select uuid, tenant_id from documents",
            "insert into `main`.`__temp__projects` (`id`, `tenant_id`) select `id`, `tenant_id` from `projects`",
        ];
        for sql in copies.iter().map(String::as_str).chain(others) {
            let stopped = rebuilt().inspect(Driver::Sqlite, sql, None, None).is_err();
            assert!(stopped, "{sql}");
        }
    }

    #[test]
    fn each_statement_that_reads_or_writes_a_closed_table_finds_it() {
        let guard = Guard::new(vec!["tasks".into()]).close("Projects");
        for (driver, sql) in [
            (Driver::Sqlite, "select * from `projects`"),
            (
                Driver::Sqlite,
                "select * from projects where tenant_id = '1' and id = 1",
            ),
            (
                Driver::Postgres,
                r#"select * from "public"."projects" where "tenant_id" = $1"#,
            ),
            (
                Driver::MySql,
                "update `projects` set `name` = ? where `id` = ?",
            ),
            (Driver::MariaDb, "delete from `PROJECTS` where `id` = ?"),
            (
                Driver::Postgres,
                r#"insert into "projects" ("tenant_id", "name") values ($1, $2)"#,
            ),
            (Driver::Postgres, r#"truncate table "projects""#),
            (
                Driver::Sqlite,
                "select * from users where exists (select * from projects where projects.user_id = users.id)",
            ),
            (
                Driver::Sqlite,
                "select * from tasks where tenant_id = '1'; select * from projects",
            ),
            (Driver::Sqlite, "this is not sql about projects"),
        ] {
            assert_eq!(guard.closed(driver, sql), Some("Projects"), "{sql}");
        }
    }

    #[test]
    fn schema_changes_and_other_tables_pass_a_closed_table() {
        let guard = Guard::new(Vec::new()).close("projects");
        for sql in [
            "select * from users",
            "select * from users where name = 'projects'",
            "select * from projects_archive",
            "not sql at all",
            "create table projects (id integer primary key, tenant_id integer not null)",
            "alter table projects add column archived_at text",
            "create index projects_tenant_id_index on projects (tenant_id)",
            "drop table projects",
        ] {
            assert_eq!(guard.closed(Driver::Sqlite, sql), None, "{sql}");
        }
    }

    #[test]
    fn a_tenant_table_isnt_closed() {
        let guard = Guard::new(vec!["projects".into()]).close("PROJECTS");

        assert_eq!(guard.closed(Driver::Sqlite, "select * from projects"), None);
        assert!(
            guard
                .inspect(Driver::Sqlite, "select * from projects", Some("1"), None)
                .is_err()
        );
    }

    #[test]
    fn a_subquery_in_from_is_checked_as_a_query_of_its_own() {
        assert!(!stopped(
            Driver::Sqlite,
            "select * from (select * from projects where tenant_id = ?) as ours",
        ));
    }

    #[test]
    fn a_join_condition_doesnt_narrow_the_table_on_the_other_side() {
        assert!(stopped(
            Driver::Sqlite,
            "select * from projects left join users on users.id = projects.user_id and projects.tenant_id = ?",
        ));
    }

    #[test]
    fn a_column_of_another_table_doesnt_narrow_this_one() {
        assert!(stopped(
            Driver::Sqlite,
            "select * from projects, users where users.tenant_id = ?",
        ));
    }

    #[test]
    fn an_unqualified_column_beside_a_subquery_doesnt_narrow_the_table() {
        assert!(stopped(
            Driver::Sqlite,
            "select * from projects, (select 1) as one where tenant_id = ?",
        ));
    }

    #[test]
    fn a_table_in_parentheses_is_still_a_source() {
        assert!(stopped(
            Driver::Sqlite,
            "select * from (projects inner join users on users.id = projects.user_id)",
        ));
    }

    #[test]
    fn a_table_of_the_same_name_in_another_schema_is_another_table() {
        assert!(stopped(
            Driver::Postgres,
            r#"select * from "projects" where "other"."projects"."tenant_id" = $1"#,
        ));
    }

    #[test]
    fn each_use_of_a_table_needs_the_tenant_condition() {
        assert!(stopped(
            Driver::Sqlite,
            "select * from projects where tenant_id = ? and id in (select parent_id from projects)",
        ));
    }

    fn by_key(driver: Driver, tenant: Option<&str>, sql: &str) -> Option<Violation> {
        let keyed = Guard::new(vec![TenantTable::new("projects").tenant_key()]);
        let violation = keyed
            .inspect(driver, sql, tenant, None)
            .err()
            .map(|(violation, ..)| violation);
        let renamed = TenantTable::new("projects")
            .column("team_id")
            .key("uuid")
            .tenant_key();
        let sql = sql
            .replace("tenant_id", "team_id")
            .replace("`id`", "`uuid`")
            .replace(r#""id""#, r#""uuid""#);
        let renamed = Guard::new(vec![renamed])
            .inspect(driver, &sql, tenant, None)
            .err()
            .map(|(violation, ..)| violation);
        assert_eq!(renamed, violation, "{sql}");
        violation
    }

    fn by_key_on_each_driver(key: &str) -> Vec<(Driver, String)> {
        vec![
            (
                Driver::Sqlite,
                format!(
                    "select `projects`.* from `projects` where `projects`.`id` = {key} limit 1"
                ),
            ),
            (
                Driver::Postgres,
                format!(r#"select * from "projects" where "projects"."id" = {key} limit 1"#),
            ),
            (
                Driver::MySql,
                format!("update `projects` set `name` = ? where `projects`.`id` = {key}"),
            ),
            (
                Driver::MariaDb,
                format!("delete from `projects` where `projects`.`id` = {key}"),
            ),
            (
                Driver::Postgres,
                format!(r#"update "projects" set "name" = $1 where {key} = "id""#),
            ),
            (
                Driver::Sqlite,
                format!("delete from `projects` where `name` = ? and (`id` = {key})"),
            ),
        ]
    }

    #[test]
    fn a_statement_by_a_key_of_the_current_tenant_passes() {
        for (driver, sql) in by_key_on_each_driver("'acme.01jf3k5f0v8xg1m7c9q2r4t6yw'") {
            assert_eq!(by_key(driver, Some("acme"), &sql), None, "{sql}");
        }
        for (driver, sql) in [
            (
                Driver::Sqlite,
                "select * from `projects` where `id` = ? and `id` = 'acme.01jf'",
            ),
            (
                Driver::Postgres,
                r#"select * from "projects" as "p" where "p"."id" = 'acme.01jf'"#,
            ),
            (
                Driver::MySql,
                "select * from `users` inner join `projects` on `projects`.`user_id` = `users`.`id` and `projects`.`id` = 'acme.01jf'",
            ),
            (
                Driver::Sqlite,
                "select * from `projects` where `tenant_id` = 'acme' and `id` = 'globex.01jf'",
            ),
            (
                Driver::Postgres,
                r#"select * from "projects" where "tenant_id" = $1 and "id" = $2"#,
            ),
        ] {
            assert_eq!(by_key(driver, Some("acme"), sql), None, "{sql}");
        }
    }

    #[test]
    fn a_statement_by_a_key_of_another_tenant_is_stopped() {
        for key in [
            "'globex.01jf3k5f0v8xg1m7c9q2r4t6yw'",
            "'acme_x.01jf3k5f0v8xg1m7c9q2r4t6yw'",
            "'acme-x.01jf3k5f0v8xg1m7c9q2r4t6yw'",
            "'ACME.01jf3k5f0v8xg1m7c9q2r4t6yw'",
            "'.acme.01jf3k5f0v8xg1m7c9q2r4t6yw'",
            "'acme'",
            "'acme01jf3k5f0v8xg1m7c9q2r4t6yw'",
            "7",
            "-7",
            "NULL",
        ] {
            for (driver, sql) in by_key_on_each_driver(key) {
                let stopped = by_key(driver, Some("acme"), &sql);
                assert_eq!(stopped, Some(Violation::OtherTenant), "{sql}");
            }
        }
        for (driver, sql) in by_key_on_each_driver("'acme.01jf'") {
            assert_eq!(
                by_key(driver, Some("acme_x"), &sql),
                Some(Violation::OtherTenant)
            );
            assert_eq!(by_key(driver, None, &sql), Some(Violation::OtherTenant));
        }
        let both = "select * from `projects` where `id` = 'acme.01jf' and `id` = 'globex.01jf'";
        assert_eq!(
            by_key(Driver::Sqlite, Some("acme"), both),
            Some(Violation::OtherTenant)
        );

        let renamed = TenantTable::new("projects")
            .column("team_id")
            .key("uuid")
            .tenant_key();
        let guard = Guard::new(vec![renamed]);
        for (sql, compared) in [
            ("select * from projects where uuid = 'globex.01jf'", "uuid"),
            ("select * from projects where team_id = 'globex'", "team_id"),
        ] {
            let stopped = guard.check(Driver::Sqlite, sql, Location::caller(), Some("acme"));
            let column = stopped.map_err(|stopped| (stopped.violation, stopped.column));
            assert_eq!(column, Err((Violation::OtherTenant, compared.to_owned())));
        }
    }

    #[test]
    fn a_bound_key_of_a_table_with_tenant_keys_is_stopped() {
        for key in ["?", "$1"] {
            for (driver, sql) in by_key_on_each_driver(key) {
                if (key == "$1") != (driver == Driver::Postgres) {
                    continue;
                }
                let stopped = by_key(driver, Some("acme"), &sql);
                assert_eq!(stopped, Some(Violation::Query(Unscoped::BoundKey)), "{sql}");
                assert_eq!(by_key(driver, None, &sql), stopped, "{sql}");
            }
        }
        let loose = "select * from `projects` where `id` = 'acme.01jf' or `name` = ?";
        assert_eq!(
            by_key(Driver::Sqlite, Some("acme"), loose),
            Some(Violation::Query(Unscoped::Missing))
        );

        let write = "update `projects` set `name` = ? where `projects`.`id` = ?";
        assert_eq!(violation(Driver::Sqlite, Some("acme"), write), None);
    }

    #[test]
    fn mysql_reads_back_the_row_that_it_inserted_by_a_bound_key() {
        let guard = Guard::new(vec![TenantTable::new("projects").tenant_key()]);
        let insert =
            "insert into `projects` (`id`, `tenant_id`, `name`) values ('acme.01jf', ?, ?)";
        let read = "select * from `projects` where `projects`.`id` = ? limit 1";
        let inserted = guard.inspect(Driver::MySql, insert, Some("acme"), None);
        assert!(matches!(inserted, Ok(Some(0))));

        let created = Some(&guard.tables[0]);
        assert!(matches!(
            guard.inspect(Driver::MySql, read, Some("acme"), created),
            Ok(None)
        ));
        assert!(matches!(
            guard.inspect(Driver::MySql, read, Some("acme"), None),
            Err((Violation::Query(Unscoped::BoundKey), ..))
        ));
    }

    #[test]
    fn an_update_that_sets_the_key_of_a_table_with_tenant_keys_is_stopped() {
        for (driver, sql) in [
            (
                Driver::Sqlite,
                "update `projects` set `id` = ? where `projects`.`id` = 'acme.01jf'",
            ),
            (
                Driver::Postgres,
                r#"update "projects" set "name" = $1, "id" = 'acme.02jf' where "tenant_id" = 'acme'"#,
            ),
            (
                Driver::MySql,
                "update `projects` as `p` set `p`.`id` = ? where `p`.`tenant_id` = 'acme'",
            ),
            (
                Driver::Postgres,
                r#"update "projects" set ("name", "id") = ($1, $2) where "tenant_id" = 'acme'"#,
            ),
            (
                Driver::Postgres,
                r#"insert into "projects" ("id", "tenant_id") values ($1, $2) on conflict ("tenant_id", "id") do update set "id" = "excluded"."id""#,
            ),
        ] {
            let stopped = by_key(driver, Some("acme"), sql);
            assert_eq!(stopped, Some(Violation::MoveKey), "{sql}");
        }
        let both = "update `projects` set `tenant_id` = ?, `id` = ? where `tenant_id` = 'acme'";
        assert_eq!(
            by_key(Driver::Sqlite, Some("acme"), both),
            Some(Violation::Move)
        );
        let without_tenant_keys = "update `projects` set `id` = ? where `tenant_id` = 'acme'";
        assert_eq!(
            violation(Driver::Sqlite, Some("acme"), without_tenant_keys),
            None
        );

        let guard = Guard::new(vec![TenantTable::new("projects").key("uuid").tenant_key()]);
        let set = "update projects set uuid = ? where tenant_id = 'acme'";
        let stopped = guard.check(Driver::Sqlite, set, Location::caller(), Some("acme"));
        let column = stopped.map_err(|stopped| (stopped.violation, stopped.column));
        assert_eq!(column, Err((Violation::MoveKey, "uuid".to_owned())));
    }

    const KEY: &str = "'acme.01jf3k5f0v8xg1m7c9q2r4t6yw'";

    fn inserts_on_each_driver(keys: &[&str]) -> Vec<(Driver, String)> {
        let rows = |row: &dyn Fn(usize, &str) -> String| {
            let rows: Vec<String> = keys
                .iter()
                .enumerate()
                .map(|(at, key)| row(at, key))
                .collect();
            rows.join(", ")
        };
        vec![
            (
                Driver::Sqlite,
                format!(
                    "insert into `projects` (`name`, `tenant_id`, `id`) values {}",
                    rows(&|_, key| format!("(?, ?, {key})"))
                ),
            ),
            (
                Driver::Postgres,
                format!(
                    r#"insert into "projects" ("id", "tenant_id", "name") values {}"#,
                    rows(&|at, key| format!("({key}, ${}, ${})", 2 * at + 1, 2 * at + 2))
                ),
            ),
            (
                Driver::MySql,
                format!(
                    "insert into `projects` (`tenant_id`, `id`, `name`) values {}",
                    rows(&|_, key| format!("(?, {key}, ?)"))
                ),
            ),
            (
                Driver::MariaDb,
                format!(
                    "insert into `projects` (`id`, `name`, `tenant_id`) values {}",
                    rows(&|_, key| format!("({key}, ?, ?)"))
                ),
            ),
        ]
    }

    #[test]
    fn an_insert_of_keys_of_the_current_tenant_passes() {
        for keys in [&[KEY][..], &[KEY, "'acme.01jf3k5f0v8xg1m7c9q2r4t6yz'"]] {
            for (driver, sql) in inserts_on_each_driver(keys) {
                assert_eq!(by_key(driver, Some("acme"), &sql), None, "{sql}");
            }
        }
    }

    #[test]
    fn an_insert_of_a_key_of_another_tenant_is_stopped() {
        for other in [
            "'globex.01jf3k5f0v8xg1m7c9q2r4t6yw'",
            "'acme_x.01jf3k5f0v8xg1m7c9q2r4t6yw'",
            "'ACME.01jf3k5f0v8xg1m7c9q2r4t6yw'",
            "'.acme.01jf3k5f0v8xg1m7c9q2r4t6yw'",
            "'acme'",
            "'acme01jf3k5f0v8xg1m7c9q2r4t6yw'",
            "7",
            "-7",
            "NULL",
        ] {
            for keys in [[other, KEY], [KEY, other]] {
                for (driver, sql) in inserts_on_each_driver(&keys) {
                    let stopped = by_key(driver, Some("acme"), &sql);
                    assert_eq!(stopped, Some(Violation::OtherTenant), "{sql}");
                    assert_eq!(by_key(driver, None, &sql), None, "{sql}");
                    assert_eq!(violation(driver, Some("acme"), &sql), None, "{sql}");
                }
            }
        }

        let guard = Guard::new(vec![TenantTable::new("projects").key("uuid").tenant_key()]);
        let insert = "insert into projects (uuid, tenant_id) values ('globex.01jf', ?)";
        let stopped = guard.check(Driver::Sqlite, insert, Location::caller(), Some("acme"));
        let column = stopped.map_err(|stopped| (stopped.violation, stopped.column));
        assert_eq!(column, Err((Violation::OtherTenant, "uuid".to_owned())));
    }

    #[test]
    fn an_insert_of_a_key_that_the_guard_cant_read_is_stopped() {
        for key in [
            "?",
            "$9",
            "lower('acme.01jf')",
            "'acme.' || 'x'",
            "(select 'acme.01jf')",
        ] {
            for (driver, sql) in inserts_on_each_driver(&[KEY, key]) {
                if key.starts_with('?') && driver == Driver::Postgres
                    || key.starts_with('$') && driver != Driver::Postgres
                {
                    continue;
                }
                let stopped = by_key(driver, Some("acme"), &sql);
                assert_eq!(stopped, Some(Violation::Query(Unscoped::BoundKey)), "{sql}");
                assert_eq!(by_key(driver, None, &sql), None, "{sql}");
                assert_eq!(violation(driver, Some("acme"), &sql), None, "{sql}");
            }
        }
    }

    #[test]
    fn an_insert_without_the_key_is_stopped() {
        for (driver, sql) in [
            (
                Driver::Sqlite,
                "insert into `projects` (`tenant_id`, `name`) values (?, ?)",
            ),
            (
                Driver::Postgres,
                r#"insert into "projects" ("tenant_id", "name") values ($1, $2) on conflict ("tenant_id", "name") do update set "name" = "excluded"."name""#,
            ),
            (
                Driver::MySql,
                "insert into `projects` (`tenant_id`, `name`) values (?, ?), (?, ?)",
            ),
        ] {
            assert_eq!(
                by_key(driver, Some("acme"), sql),
                Some(Violation::Insert),
                "{sql}"
            );
            assert_eq!(by_key(driver, None, sql), None, "{sql}");
            assert_eq!(violation(driver, Some("acme"), sql), None, "{sql}");
        }

        let guard = Guard::new(vec![TenantTable::new("projects").key("uuid").tenant_key()]);
        for (sql, column) in [
            (
                "insert into projects (tenant_id, name) values (?, ?)",
                "uuid",
            ),
            (
                "insert into projects (uuid, name) values ('acme.01jf', ?)",
                "tenant_id",
            ),
        ] {
            let stopped = guard.check(Driver::Sqlite, sql, Location::caller(), Some("acme"));
            let stopped = stopped.map_err(|stopped| (stopped.violation, stopped.column));
            assert_eq!(
                stopped,
                Err((Violation::Insert, column.to_owned())),
                "{sql}"
            );
        }
    }

    #[test]
    fn an_insert_of_the_rows_of_a_query_into_a_table_with_tenant_keys_is_unchecked() {
        for (driver, sql) in [
            (
                Driver::Sqlite,
                "insert into `projects` (`id`, `tenant_id`, `name`) select `id`, `tenant_id`, `name` from `users`",
            ),
            (
                Driver::Postgres,
                r#"insert into "projects" ("id", "tenant_id", "name") select 'acme.01jf', $1, $2"#,
            ),
            (
                Driver::MySql,
                "insert into `projects` (`id`, `tenant_id`) select `id`, `tenant_id` from `boards` where `tenant_id` = 'acme'",
            ),
            (
                Driver::MariaDb,
                "insert into `projects` (`id`, `tenant_id`) select * from (select 'acme.01jf', ?) as `copied`",
            ),
            (
                Driver::Postgres,
                r#"insert into "projects" ("id", "tenant_id") values ('acme.01jf', $1) union select 'acme.02jf', $2"#,
            ),
        ] {
            let stopped = by_key(driver, Some("acme"), sql);
            assert_eq!(stopped, Some(Violation::Unchecked), "{sql}");
            assert_eq!(by_key(driver, None, sql), None, "{sql}");
            assert_eq!(violation(driver, Some("acme"), sql), None, "{sql}");
        }

        let scoped = "insert into `projects` (`id`, `tenant_id`) select `id`, `tenant_id` from `projects` where `tenant_id` = 'acme'";
        let stopped = by_key(Driver::Sqlite, Some("acme"), scoped);
        assert_eq!(stopped, Some(Violation::Unchecked));
        assert_eq!(violation(Driver::Sqlite, Some("acme"), scoped), None);
    }

    #[test]
    fn an_upsert_by_the_key_of_a_table_with_tenant_keys_passes_on_postgres_and_sqlite() {
        let sqlite = |key: &str, target: &str| {
            format!(
                "insert into `projects` (`id`, `tenant_id`, `name`) values ({key}, ?, ?) \
                 on conflict {target} do update set `name` = `excluded`.`name`"
            )
        };
        let postgres = |key: &str, target: &str| {
            format!(
                r#"insert into "projects" ("id", "tenant_id", "name") values ({key}, $1, $2), ('acme.02jf', $3, $4) on conflict {target} do update set "name" = "excluded"."name""#
            )
        };
        let by_the_key = [
            (Driver::Sqlite, sqlite(KEY, "(`id`)")),
            (Driver::Sqlite, sqlite(KEY, "(`name`, `id`)")),
            (Driver::Postgres, postgres(KEY, r#"("id")"#)),
            (
                Driver::Postgres,
                postgres(KEY, r#"("id") where "name" <> 'x'"#),
            ),
        ];
        for (driver, sql) in &by_the_key {
            assert_eq!(by_key(*driver, Some("acme"), sql), None, "{sql}");
            let outside = by_key(*driver, None, sql);
            assert_eq!(
                outside,
                Some(Violation::Query(Unscoped::UniqueKey)),
                "{sql}"
            );
            let without_tenant_keys = violation(*driver, Some("acme"), sql);
            let unscoped = Some(Violation::Query(Unscoped::UniqueKey));
            assert_eq!(without_tenant_keys, unscoped, "{sql}");
        }

        for (driver, sql, stopped) in [
            (
                Driver::Sqlite,
                sqlite("'globex.01jf'", "(`id`)"),
                Violation::OtherTenant,
            ),
            (
                Driver::Postgres,
                postgres("$5", r#"("id")"#),
                Violation::Query(Unscoped::BoundKey),
            ),
            (
                Driver::Sqlite,
                sqlite(KEY, "(`name`)"),
                Violation::Query(Unscoped::UniqueKey),
            ),
            (
                Driver::Sqlite,
                format!(
                    "insert into `projects` (`id`, `tenant_id`, `name`) values ({KEY}, ?, ?) \
                     on conflict do update set `name` = `excluded`.`name`"
                ),
                Violation::Query(Unscoped::UniqueKey),
            ),
            (
                Driver::Postgres,
                postgres(KEY, "on constraint projects_pkey"),
                Violation::Query(Unscoped::UniqueKey),
            ),
            (
                Driver::MySql,
                format!(
                    "insert into `projects` (`id`, `tenant_id`, `name`) values ({KEY}, ?, ?) \
                     on duplicate key update `name` = values(`name`)"
                ),
                Violation::Query(Unscoped::AnyUniqueKey),
            ),
            (
                Driver::MariaDb,
                format!(
                    "insert into `projects` (`id`, `tenant_id`, `name`) values ({KEY}, ?, ?) \
                     on duplicate key update `name` = values(`name`)"
                ),
                Violation::Query(Unscoped::AnyUniqueKey),
            ),
            (
                Driver::Sqlite,
                format!(
                    "insert or replace into `projects` (`id`, `tenant_id`, `name`) values ({KEY}, ?, ?)"
                ),
                Violation::Query(Unscoped::AnyUniqueKey),
            ),
        ] {
            assert_eq!(by_key(driver, Some("acme"), &sql), Some(stopped), "{sql}");
        }
    }

    fn violation(driver: Driver, tenant: Option<&str>, sql: &str) -> Option<Violation> {
        let guard = Guard::new(vec!["projects".into()]);
        guard
            .inspect(driver, sql, tenant, None)
            .err()
            .map(|(violation, ..)| violation)
    }

    #[test]
    fn a_literal_of_the_current_tenant_or_a_bound_value_passes() {
        for (tenant, condition) in [
            (Some("1"), "tenant_id = '1'"),
            (Some("1"), "'1' = tenant_id"),
            (Some("acme"), "tenant_id = 'acme'"),
            (Some("-5"), "tenant_id = '-5'"),
            (Some("07"), "tenant_id = '07'"),
            (Some("1"), "tenant_id = ?"),
            (None, "tenant_id = ?"),
            (Some("1"), "tenant_id = '1' and tenant_id = ?"),
        ] {
            let sql = format!("select * from projects where {condition}");
            assert_eq!(violation(Driver::Sqlite, tenant, &sql), None, "{sql}");
        }
        let other_table = "select * from users where tenant_id = 2";
        assert_eq!(violation(Driver::Sqlite, Some("1"), other_table), None);
    }

    #[test]
    fn a_literal_that_isnt_the_current_tenant_is_stopped() {
        for (driver, tenant, condition) in [
            (Driver::Sqlite, Some("1"), "tenant_id = 1"),
            (Driver::Sqlite, Some("1"), "1 = tenant_id"),
            (Driver::MySql, Some("7"), "tenant_id = 7"),
            (Driver::Sqlite, Some("-5"), "tenant_id = -5"),
            (Driver::Sqlite, Some("2"), "tenant_id = '1'"),
            (Driver::Sqlite, None, "tenant_id = '1'"),
            (Driver::Sqlite, Some("acme"), "tenant_id = 'globex'"),
            (Driver::Sqlite, Some("acme"), "tenant_id = 1"),
            (Driver::Sqlite, Some("1"), "tenant_id = 'acme'"),
            (Driver::Sqlite, Some("007"), "tenant_id = '7'"),
            (Driver::Sqlite, Some("7"), "tenant_id = '07'"),
            (Driver::Sqlite, Some("5"), "tenant_id = '-5'"),
            (Driver::Sqlite, Some("-5"), "tenant_id = '5'"),
            (Driver::Sqlite, Some("1"), "tenant_id = NULL"),
            (Driver::Postgres, Some("1"), "tenant_id = E'1'"),
            (Driver::MySql, Some("1"), r#"tenant_id = "1""#),
            (
                Driver::Sqlite,
                Some("1"),
                "tenant_id = ? and tenant_id = '2'",
            ),
            (
                Driver::Sqlite,
                Some("1"),
                "'2' = tenant_id and tenant_id = '1'",
            ),
            (
                Driver::Sqlite,
                Some("1"),
                "tenant_id = 1 and tenant_id = '1'",
            ),
        ] {
            let sql = format!("select * from projects where {condition}");
            let stopped = violation(driver, tenant, &sql);
            assert_eq!(stopped, Some(Violation::OtherTenant), "{sql}");
        }
        for sql in [
            "update projects set name = ? where id = ? and tenant_id = 2",
            "select * from users inner join projects on projects.user_id = users.id and projects.tenant_id = 2",
            "select * from users where exists (select * from projects where projects.user_id = users.id and projects.tenant_id = 2)",
        ] {
            let stopped = violation(Driver::Sqlite, Some("1"), sql);
            assert_eq!(stopped, Some(Violation::OtherTenant), "{sql}");
        }
    }

    #[test]
    fn a_signed_text_or_a_plus_is_no_tenant_condition() {
        for condition in ["tenant_id = -'1'", "tenant_id = +1"] {
            let sql = format!("select * from projects where {condition}");
            let stopped = violation(Driver::Sqlite, Some("1"), &sql);
            assert_eq!(stopped, Some(Violation::Query(Unscoped::Loose)), "{sql}");
        }
    }

    #[test]
    fn a_stopped_query_names_what_it_has_in_place_of_the_tenant_condition() {
        for (unscoped, sql) in [
            (Unscoped::Missing, "select * from projects"),
            (Unscoped::Missing, "select * from projects where id = ?"),
            (
                Unscoped::Missing,
                "select * from projects where id in (select parent_id from projects where tenant_id = '1')",
            ),
            (
                Unscoped::Missing,
                "select * from users inner join projects on projects.user_id = users.id where tenant_id = '1'",
            ),
            (
                Unscoped::Missing,
                "select * from projects, users where users.tenant_id = '1'",
            ),
            (Unscoped::Missing, "select * from projects where 1 = 2"),
            (Unscoped::Missing, "select * from projects where 1 = 0"),
            (Unscoped::Missing, "select * from projects where '1' = '1'"),
            (
                Unscoped::Missing,
                "select * from projects where id in (select id from users where 1 = 1)",
            ),
            (
                Unscoped::Loose,
                "select * from projects where tenant_id = '1' or name = ?",
            ),
            (
                Unscoped::Loose,
                "select * from projects where not (tenant_id = '1')",
            ),
            (
                Unscoped::Loose,
                "select * from projects where tenant_id in ('1', '2')",
            ),
            (
                Unscoped::Loose,
                "select * from projects where (tenant_id = '1' or tenant_id = '2')",
            ),
            (
                Unscoped::Loose,
                "select * from projects where exists (select 1 from users) or tenant_id = '1'",
            ),
            (
                Unscoped::Loose,
                "select * from users inner join projects on projects.user_id = users.id or projects.tenant_id = '1'",
            ),
            (
                Unscoped::Loose,
                "update projects set name = ? where id = ? or tenant_id = '1'",
            ),
            (Unscoped::EachRow, "select * from projects where 1 = 1"),
            (
                Unscoped::EachRow,
                "select * from projects where 1 = 1 and tenant_id <> '2'",
            ),
            (
                Unscoped::EachRow,
                "select * from users where exists (select * from projects where 1 = 1 and projects.user_id = users.id)",
            ),
            (Unscoped::NoRow, "select * from projects where 0 = 1"),
            (
                Unscoped::NoRow,
                "select * from projects where 0 = 1 or name = ?",
            ),
            (
                Unscoped::NoRow,
                "select * from projects where 1 = 1 and 0 = 1",
            ),
            (
                Unscoped::NoRow,
                "select * from projects where 0 = 1 and 1 = 1",
            ),
        ] {
            let stopped = violation(Driver::Sqlite, Some("1"), sql);
            assert_eq!(stopped, Some(Violation::Query(unscoped)), "{sql}");
        }
    }

    mod generated {
        use proptest::prelude::*;

        use super::*;

        #[derive(Clone, Copy, Debug)]
        enum Qualifier {
            None,
            Table,
            Alias,
            Other,
        }

        impl Qualifier {
            fn refers(self, alias: bool) -> bool {
                match self {
                    Self::None => true,
                    Self::Table => !alias,
                    Self::Alias => alias,
                    Self::Other => false,
                }
            }
        }

        #[derive(Clone, Copy, Debug)]
        enum Value {
            Number,
            Negative,
            Text,
            NumberText,
            NegativeText,
            Null,
            Placeholder,
            Key,
            OtherKey,
        }

        const TENANTS: [Option<&str>; 5] = [Some("1"), Some("-1"), Some("acme"), Some("2"), None];

        const LOOSE: [&str; 11] = [
            "{q}tenant_id <> {v}",
            "{q}tenant_id > {v}",
            "{q}tenant_id IN ({v}, {v})",
            "{q}tenant_id = {q}user_id",
            "{q}tenant_id IS NULL",
            "{q}tenant_id = {v} + 1",
            "{q}name = {v}",
            "{q}id > {v}",
            "1 = 1",
            "0 = 1",
            "name = 'projects'",
        ];

        #[derive(Clone, Copy, Debug)]
        enum Atom {
            Tenant(Qualifier, Value, bool),
            Key(Qualifier, Value, bool),
            Loose(usize, Qualifier, Value),
        }

        #[derive(Clone, Debug)]
        enum Condition {
            Atom(Atom),
            Nested(Box<Condition>),
            Not(Box<Condition>),
            And(Box<Condition>, Box<Condition>),
            Or(Box<Condition>, Box<Condition>),
        }

        impl Condition {
            fn conjuncts(&self) -> Vec<&Self> {
                match self {
                    Self::Nested(inner) => inner.conjuncts(),
                    Self::And(left, right) => [left.conjuncts(), right.conjuncts()].concat(),
                    _ => vec![self],
                }
            }

            fn atoms(&self) -> Vec<Atom> {
                match self {
                    Self::Atom(atom) => vec![*atom],
                    Self::Nested(inner) | Self::Not(inner) => inner.atoms(),
                    Self::And(left, right) | Self::Or(left, right) => {
                        [left.atoms(), right.atoms()].concat()
                    }
                }
            }
        }

        #[derive(Clone, Debug)]
        enum Kind {
            Select { alias: bool },
            Update { sets: &'static str },
            Delete,
            Insert(Vec<&'static str>, Value),
        }

        #[derive(Clone, Debug)]
        struct Statement {
            driver: Driver,
            quoted: bool,
            tenant: bool,
            tenant_keys: bool,
            current: Option<&'static str>,
            kind: Kind,
            condition: Option<Condition>,
        }

        impl Statement {
            fn guard(&self) -> Guard {
                let projects = TenantTable::new("projects");
                if self.tenant_keys {
                    Guard::new(vec![projects.tenant_key()])
                } else {
                    Guard::new(vec![projects])
                }
            }

            fn violation(&self) -> Option<Violation> {
                let (write, alias) = match &self.kind {
                    _ if !self.tenant => return None,
                    Kind::Insert(columns, key) => return self.inserts(columns, *key),
                    Kind::Update { sets: "tenant_id" } => return Some(Violation::Move),
                    Kind::Update { sets: "id" } if self.tenant_keys => {
                        return Some(Violation::MoveKey);
                    }
                    Kind::Select { alias } => (false, *alias),
                    Kind::Update { .. } | Kind::Delete => (true, false),
                };
                let conjuncts = self.condition.as_ref().map_or_default(Condition::conjuncts);
                let tenants: Vec<Value> = conjuncts
                    .iter()
                    .filter_map(|condition| match condition {
                        Condition::Atom(Atom::Tenant(qualifier, value, _))
                            if qualifier.refers(alias) =>
                        {
                            Some(*value)
                        }
                        _ => None,
                    })
                    .collect();
                let keys: Vec<Value> = conjuncts
                    .iter()
                    .filter_map(|condition| match condition {
                        Condition::Atom(Atom::Key(qualifier, value, _))
                            if qualifier.refers(alias) =>
                        {
                            Some(*value)
                        }
                        _ => None,
                    })
                    .collect();
                if tenants
                    .iter()
                    .any(|value| self.names_another_tenant(*value))
                {
                    return Some(Violation::OtherTenant);
                }
                if !tenants.is_empty() {
                    return None;
                }
                if self.tenant_keys && !keys.is_empty() {
                    if keys
                        .iter()
                        .any(|value| self.names_a_key_of_another_tenant(*value))
                    {
                        return Some(Violation::OtherTenant);
                    }
                    if keys.iter().any(|key| !matches!(key, Value::Placeholder)) {
                        return None;
                    }
                    return Some(Violation::Query(Unscoped::BoundKey));
                }
                if write && !keys.is_empty() {
                    return None;
                }

                Some(Violation::Query(self.unscoped(alias)))
            }

            fn inserts(&self, columns: &[&str], key: Value) -> Option<Violation> {
                if !columns.contains(&"tenant_id") {
                    Some(Violation::Insert)
                } else if !self.tenant_keys || self.current.is_none() {
                    None
                } else if !columns.contains(&"id") {
                    Some(Violation::Insert)
                } else if self.names_a_key_of_another_tenant(key) {
                    Some(Violation::OtherTenant)
                } else if matches!(key, Value::Placeholder) {
                    Some(Violation::Query(Unscoped::BoundKey))
                } else {
                    None
                }
            }

            fn names_a_key_of_another_tenant(&self, value: Value) -> bool {
                match value {
                    Value::Key => self.current != Some("acme"),
                    Value::Placeholder => false,
                    _ => true,
                }
            }

            fn unscoped(&self, alias: bool) -> Unscoped {
                let atoms = self.condition.as_ref().map_or_default(Condition::atoms);
                let loose = |text: &str| {
                    atoms
                        .iter()
                        .any(|atom| matches!(atom, Atom::Loose(at, ..) if LOOSE[*at] == text))
                };
                let named = atoms.iter().any(|atom| match atom {
                    Atom::Tenant(qualifier, ..) => qualifier.refers(alias),
                    Atom::Loose(at, qualifier, _) => {
                        LOOSE[*at].contains("{q}tenant_id") && qualifier.refers(alias)
                    }
                    Atom::Key(..) => false,
                });
                if loose("0 = 1") {
                    Unscoped::NoRow
                } else if loose("1 = 1") {
                    Unscoped::EachRow
                } else if named {
                    Unscoped::Loose
                } else {
                    Unscoped::Missing
                }
            }

            fn names_another_tenant(&self, value: Value) -> bool {
                let named = match value {
                    Value::Text => "acme",
                    Value::NumberText => "1",
                    Value::NegativeText => "-1",
                    Value::Key => "acme.01jf",
                    Value::OtherKey => "acme_x.01jf",
                    Value::Number | Value::Negative | Value::Null => return true,
                    Value::Placeholder => return false,
                };
                self.current != Some(named)
            }

            fn ident(&self, name: &str) -> String {
                match (self.quoted, self.driver) {
                    (false, _) => name.to_owned(),
                    (true, Driver::MySql | Driver::MariaDb | Driver::Sqlite) => format!("`{name}`"),
                    (true, Driver::Postgres) => format!(r#""{name}""#),
                }
            }

            fn table(&self) -> String {
                self.ident(if self.tenant { "projects" } else { "users" })
            }

            fn value(&self, value: Value) -> &'static str {
                match (value, self.driver) {
                    (Value::Number, _) => "1",
                    (Value::Negative, _) => "-1",
                    (Value::Text, _) => "'acme'",
                    (Value::NumberText, _) => "'1'",
                    (Value::NegativeText, _) => "'-1'",
                    (Value::Null, _) => "NULL",
                    (Value::Placeholder, Driver::Postgres) => "$1",
                    (Value::Placeholder, _) => "?",
                    (Value::Key, _) => "'acme.01jf'",
                    (Value::OtherKey, _) => "'acme_x.01jf'",
                }
            }

            fn atom(&self, atom: Atom) -> String {
                let qualifier = |qualifier| match qualifier {
                    Qualifier::None => String::new(),
                    Qualifier::Table => format!("{}.", self.table()),
                    Qualifier::Alias => format!("{}.", self.ident("p")),
                    Qualifier::Other => format!("{}.", self.ident("other")),
                };
                let equals = |column, q, v, flipped| {
                    let column = format!("{}{}", qualifier(q), self.ident(column));
                    let value = self.value(v);
                    if flipped {
                        format!("{value} = {column}")
                    } else {
                        format!("{column} = {value}")
                    }
                };
                match atom {
                    Atom::Tenant(q, v, flipped) => equals("tenant_id", q, v, flipped),
                    Atom::Key(q, v, flipped) => equals("id", q, v, flipped),
                    Atom::Loose(at, q, v) => LOOSE[at]
                        .replace("{q}", &qualifier(q))
                        .replace("{v}", self.value(v)),
                }
            }

            fn condition(&self, condition: &Condition) -> String {
                let and_binds_tighter_than_or = |operand: &Condition, in_an_and: bool| match operand
                {
                    Condition::Or(..) if in_an_and => format!("({})", self.condition(operand)),
                    _ => self.condition(operand),
                };
                match condition {
                    Condition::Atom(atom) => self.atom(*atom),
                    Condition::Nested(inner) => format!("({})", self.condition(inner)),
                    Condition::Not(inner) => format!("NOT ({})", self.condition(inner)),
                    Condition::And(left, right) => {
                        format!(
                            "{} AND {}",
                            and_binds_tighter_than_or(left, true),
                            and_binds_tighter_than_or(right, true)
                        )
                    }
                    Condition::Or(left, right) => {
                        format!(
                            "{} OR {}",
                            and_binds_tighter_than_or(left, false),
                            and_binds_tighter_than_or(right, false)
                        )
                    }
                }
            }

            fn sql(&self) -> String {
                let table = self.table();
                let filter = self
                    .condition
                    .as_ref()
                    .map_or_default(|condition| format!(" WHERE {}", self.condition(condition)));
                match &self.kind {
                    Kind::Select { alias: false } => format!("SELECT * FROM {table}{filter}"),
                    Kind::Select { alias: true } => {
                        format!("SELECT * FROM {table} AS {}{filter}", self.ident("p"))
                    }
                    Kind::Update { sets } => {
                        let column = self.ident(sets);
                        format!("UPDATE {table} SET {column} = 'acme'{filter}")
                    }
                    Kind::Delete => format!("DELETE FROM {table}{filter}"),
                    Kind::Insert(columns, key) => {
                        let names: Vec<_> = columns.iter().map(|name| self.ident(name)).collect();
                        let values: Vec<_> = columns
                            .iter()
                            .map(|name| if *name == "id" { self.value(*key) } else { "1" })
                            .collect();
                        format!(
                            "INSERT INTO {table} ({}) VALUES ({})",
                            names.join(", "),
                            values.join(", ")
                        )
                    }
                }
            }
        }

        fn qualifier() -> impl Strategy<Value = Qualifier> {
            prop_oneof![
                3 => Just(Qualifier::None),
                2 => Just(Qualifier::Table),
                1 => Just(Qualifier::Alias),
                1 => Just(Qualifier::Other),
            ]
        }

        fn value() -> impl Strategy<Value = Value> {
            prop_oneof![
                Just(Value::Number),
                Just(Value::Negative),
                Just(Value::Text),
                Just(Value::NumberText),
                Just(Value::NegativeText),
                Just(Value::Null),
                Just(Value::Placeholder),
                Just(Value::Key),
                Just(Value::OtherKey)
            ]
        }

        fn condition() -> impl Strategy<Value = Condition> {
            let atom = prop_oneof![
                2 => (qualifier(), value(), any::<bool>())
                    .prop_map(|(q, v, flipped)| Atom::Tenant(q, v, flipped)),
                1 => (qualifier(), value(), any::<bool>())
                    .prop_map(|(q, v, flipped)| Atom::Key(q, v, flipped)),
                2 => (0..LOOSE.len(), qualifier(), value())
                    .prop_map(|(at, q, v)| Atom::Loose(at, q, v)),
            ];
            atom.prop_map(Condition::Atom)
                .prop_recursive(4, 16, 2, |inner| {
                    let pair = (inner.clone(), inner.clone());
                    prop_oneof![
                        1 => inner.clone().prop_map(|inner| Condition::Nested(Box::new(inner))),
                        1 => inner.clone().prop_map(|inner| Condition::Not(Box::new(inner))),
                        3 => pair.prop_map(|(l, r)| Condition::And(Box::new(l), Box::new(r))),
                        2 => (inner.clone(), inner)
                            .prop_map(|(l, r)| Condition::Or(Box::new(l), Box::new(r))),
                    ]
                })
        }

        fn statement() -> impl Strategy<Value = Statement> {
            let kind = prop_oneof![
                any::<bool>().prop_map(|alias| Kind::Select { alias }),
                prop::sample::select(vec!["name", "tenant_id", "id"])
                    .prop_map(|sets| Kind::Update { sets }),
                Just(Kind::Delete),
                (
                    prop::sample::subsequence(vec!["tenant_id", "name", "user_id", "id"], 1..=4)
                        .prop_shuffle(),
                    value(),
                )
                    .prop_map(|(columns, key)| Kind::Insert(columns, key)),
            ];
            (
                prop::sample::select(DRIVERS.to_vec()),
                any::<bool>(),
                prop::bool::weighted(0.8),
                any::<bool>(),
                prop::sample::select(TENANTS.to_vec()),
                kind,
                prop::option::weighted(0.9, condition()),
            )
                .prop_map(
                    |(driver, quoted, tenant, tenant_keys, current, kind, condition)| Statement {
                        driver,
                        quoted,
                        tenant,
                        tenant_keys,
                        current,
                        kind,
                        condition,
                    },
                )
        }

        fn on_each_driver(sql: &str) -> Result<(), TestCaseError> {
            let guard = Guard::new(vec!["projects".into()]);
            let named = sql.to_ascii_lowercase().contains("projects");
            for driver in DRIVERS {
                let stopped = guard.inspect(driver, sql, Some("1"), None).is_err();
                let from_text = runs_sql_from_text(driver, sql);
                prop_assert!(named || from_text || !stopped, "{:?} stops {}", driver, sql);
            }
            Ok(())
        }

        fn words() -> impl Strategy<Value = String> {
            const WORDS: [&str; 40] = [
                "select",
                "update",
                "delete",
                "insert",
                "into",
                "values",
                "from",
                "where",
                "set",
                "and",
                "or",
                "not",
                "in",
                "exists",
                "join",
                "left",
                "on",
                "using",
                "union",
                "with",
                "as",
                "(",
                ")",
                ",",
                ".",
                ";",
                "*",
                "=",
                "<>",
                "?",
                "$1",
                "1",
                "'a'",
                "null",
                "projects",
                "projects",
                "`projects`",
                "\"projects\"",
                "tenant_id",
                "id",
            ];
            prop::collection::vec(prop::sample::select(WORDS.to_vec()), 0..40)
                .prop_map(|words| words.join(" "))
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1000))]

            #[test]
            fn the_guard_agrees_with_the_grammar(statement in statement()) {
                let sql = statement.sql();
                let guard = statement.guard();
                let inspected = guard.inspect(statement.driver, &sql, statement.current, None);

                let parsed = !matches!(inspected, Err((Violation::Unchecked, ..)));
                prop_assert!(parsed, "the parser refuses {}", sql);
                let violation = inspected.err().map(|(violation, ..)| violation);
                prop_assert_eq!(violation, statement.violation(), "{}", sql);
            }

            #[test]
            fn the_guard_checks_any_words_without_a_panic(sql in words()) {
                on_each_driver(&sql)?;
            }

            #[test]
            fn the_guard_checks_any_text_without_a_panic(
                before in any::<String>(),
                after in any::<String>(),
            ) {
                on_each_driver(&format!("{before}{after}"))?;
                on_each_driver(&format!("{before}projects{after}"))?;
            }
        }
    }

    fn joined(driver: Driver, tenant: Option<&str>, sql: &str) -> Option<(Violation, String)> {
        let guard = Guard::new(vec![
            TenantTable::new("labels").tenant_key(),
            TenantTable::new("tickets").tenant_key(),
            TenantTable::join("label_ticket", ["label_id", "ticket_id"]),
            TenantTable::new("documents").column("team_id").key("uuid"),
        ]);
        guard
            .inspect(driver, sql, tenant, None)
            .err()
            .map(|(violation, _, column)| (violation, column.to_owned()))
    }

    const ACME: &str = "'acme.01jf3k5f0v8xg1m7c9q2r4t6yw'";
    const OTHER_ACME: &str = "'acme.01jf3k5f0v8xg1m7c9q2r4t6yx'";
    const GLOBEX: &str = "'globex.01jf3k5f0v8xg1m7c9q2r4t6yw'";

    #[test]
    fn a_statement_on_a_join_table_by_a_key_of_the_tenant_passes() {
        for (driver, sql) in [
            (
                Driver::Sqlite,
                format!("select * from label_ticket where label_id = {ACME}"),
            ),
            (
                Driver::Postgres,
                format!(r#"delete from "label_ticket" where "label_ticket"."label_id" = {ACME} and "label_ticket"."ticket_id" in ({ACME}, {OTHER_ACME})"#),
            ),
            (
                Driver::MySql,
                format!("update `label_ticket` set `note` = ? where `ticket_id` = {ACME}"),
            ),
            (
                Driver::MariaDb,
                format!("select `tickets`.*, `label_ticket`.`label_id` as `laravel_through_key` from `tickets` inner join `label_ticket` on `label_ticket`.`ticket_id` = `tickets`.`id` where `tickets`.`tenant_id` = 'acme' and `label_ticket`.`label_id` in ({ACME}, {OTHER_ACME})"),
            ),
            (
                Driver::Sqlite,
                "select count(*) as `aggregate` from `labels` where `labels`.`tenant_id` = 'acme' and exists (select * from `tickets` inner join `label_ticket` on `label_ticket`.`ticket_id` = `tickets`.`id` where `tickets`.`tenant_id` = 'acme' and `label_ticket`.`label_id` = `labels`.`id`)".to_owned(),
            ),
            (
                Driver::Postgres,
                r#"delete from "label_ticket" using "tickets" where "label_ticket"."ticket_id" = "tickets"."id" and "tickets"."tenant_id" = 'acme'"#.to_owned(),
            ),
        ] {
            assert_eq!(joined(driver, Some("acme"), &sql), None, "{sql}");
        }
    }

    #[test]
    fn a_statement_on_a_join_table_without_a_key_of_the_tenant_is_stopped() {
        let missing =
            |column: &str| Some((Violation::Query(Unscoped::MissingKey), column.to_owned()));
        let other = |column: &str| Some((Violation::OtherTenant, column.to_owned()));
        let bound = |column: &str| Some((Violation::Query(Unscoped::BoundKey), column.to_owned()));
        for (driver, sql, stopped) in [
            (Driver::Sqlite, "select label_id, ticket_id from label_ticket".to_owned(), missing("label_id")),
            (Driver::MySql, "delete from label_ticket where ticket_id not like 'acme.%'".to_owned(), missing("label_id")),
            (Driver::Postgres, format!("select * from label_ticket where label_id = {ACME} or ticket_id = {GLOBEX}"), missing("label_id")),
            (Driver::Postgres, format!("select * from label_ticket where label_id not in ({ACME})"), missing("label_id")),
            (Driver::Sqlite, format!("select * from label_ticket where ticket_id = {GLOBEX}"), other("ticket_id")),
            (Driver::MariaDb, format!("delete from label_ticket where label_id = {ACME} and ticket_id = {GLOBEX}"), other("ticket_id")),
            (Driver::MySql, format!("select * from label_ticket where label_id in ({ACME}, {GLOBEX})"), other("label_id")),
            (Driver::Sqlite, format!("select * from label_ticket where label_id in ({ACME}, 7)"), other("label_id")),
            (Driver::Sqlite, "select * from label_ticket where label_id = ?".to_owned(), bound("label_id")),
            (Driver::Postgres, "select * from label_ticket where ticket_id in ($1)".to_owned(), bound("ticket_id")),
            (
                Driver::Sqlite,
                "select * from tickets inner join label_ticket on label_ticket.ticket_id = tickets.name where tickets.tenant_id = 'acme'".to_owned(),
                missing("label_id"),
            ),
            (
                Driver::Sqlite,
                "select * from documents inner join label_ticket on label_ticket.ticket_id = documents.uuid where documents.team_id = 'acme'".to_owned(),
                None,
            ),
            (
                Driver::Sqlite,
                "select * from label_ticket a inner join label_ticket b on a.ticket_id = b.label_id where b.label_id = 'acme.01jf3k5f0v8xg1m7c9q2r4t6yw'".to_owned(),
                missing("label_id"),
            ),
            (
                Driver::Sqlite,
                "select * from tickets inner join label_ticket on ticket_id = id where tickets.tenant_id = 'acme'".to_owned(),
                missing("label_id"),
            ),
        ] {
            assert_eq!(joined(driver, Some("acme"), &sql), stopped, "{sql}");
        }
        let sql = format!("select * from label_ticket where label_id = {ACME}");
        assert_eq!(joined(Driver::Sqlite, None, &sql), other("label_id"));
    }

    #[test]
    fn an_insert_into_a_join_table_writes_keys_of_the_tenant() {
        let insert = |label: &str, ticket: &str| {
            format!(
                "insert into `label_ticket` (`label_id`, `ticket_id`) values ({label}, {ticket})"
            )
        };
        assert_eq!(
            joined(Driver::Sqlite, Some("acme"), &insert(ACME, OTHER_ACME)),
            None
        );
        assert_eq!(joined(Driver::Sqlite, None, &insert(ACME, GLOBEX)), None);
        for (sql, stopped) in [
            (insert(ACME, GLOBEX), (Violation::OtherTenant, "ticket_id")),
            (insert(GLOBEX, ACME), (Violation::OtherTenant, "label_id")),
            (
                insert("?", ACME),
                (Violation::Query(Unscoped::BoundKey), "label_id"),
            ),
            (
                format!("insert into `label_ticket` (`label_id`) values ({ACME})"),
                (Violation::Insert, "ticket_id"),
            ),
            (
                format!(
                    "insert into `label_ticket` (`label_id`, `ticket_id`) select {ACME}, `id` from `tickets`"
                ),
                (Violation::Unchecked, "label_id"),
            ),
            (
                format!(
                    "update `label_ticket` set `ticket_id` = {OTHER_ACME} where `label_id` = {ACME}"
                ),
                (Violation::MoveKey, "ticket_id"),
            ),
            (
                format!(
                    "replace into `label_ticket` (`label_id`, `ticket_id`) values ({ACME}, {OTHER_ACME})"
                ),
                (Violation::Query(Unscoped::AnyUniqueKey), "label_id"),
            ),
        ] {
            let stopped = Some((stopped.0, stopped.1.to_owned()));
            assert_eq!(joined(Driver::MySql, Some("acme"), &sql), stopped, "{sql}");
        }
        let upsert = |target: &str| {
            format!(
                r#"insert into "label_ticket" ("label_id", "ticket_id", "note") values ({ACME}, {OTHER_ACME}, $1) on conflict ({target}) do update set "note" = excluded."note""#
            )
        };
        assert_eq!(
            joined(
                Driver::Postgres,
                Some("acme"),
                &upsert(r#""label_id", "ticket_id""#)
            ),
            None
        );
        assert_eq!(
            joined(Driver::Postgres, Some("acme"), &upsert(r#""note""#)),
            Some((Violation::Query(Unscoped::UniqueKey), "label_id".to_owned()))
        );
    }

    #[test]
    fn a_join_table_has_its_keys_and_no_tenant_column() {
        let join = TenantTable::join("label_ticket", ["label_id", "ticket_id"]);
        assert_eq!(join.join_keys(), ["label_id", "ticket_id"]);
        assert_eq!(TenantTable::new("tickets").join_keys(), [""; 0]);
        let sql =
            format!("select * from label_ticket where tenant_id = 'acme' and label_id = {GLOBEX}");
        assert_eq!(
            joined(Driver::Sqlite, Some("acme"), &sql),
            Some((Violation::OtherTenant, "label_id".to_owned()))
        );
    }

    #[test]
    fn a_modifier_of_an_update_or_a_delete_on_mysql_keeps_its_table() {
        for driver in [Driver::MySql, Driver::MariaDb] {
            for sql in [
                "update ignore projects set name = 'x'",
                "update low_priority projects set name = 'x'",
                "update low_priority ignore projects set name = 'x'",
                "UPDATE IGNORE `projects` SET `name` = 'x'",
                "delete quick from projects",
                "delete low_priority quick ignore from projects where name = 'x'",
            ] {
                let stopped = violation(driver, Some("1"), sql);
                assert_eq!(
                    stopped,
                    Some(Violation::Query(Unscoped::Missing)),
                    "{driver:?} {sql}"
                );
                assert!(violation(driver, None, sql).is_some(), "{driver:?} {sql}");
            }
            for sql in [
                "update ignore projects set name = 'x' where tenant_id = '1'",
                "update low_priority ignore projects set name = 'x' where tenant_id = '1'",
                "delete low_priority quick ignore from projects where tenant_id = '1'",
                "update `ignore` projects set name = 'x'",
            ] {
                assert_eq!(violation(driver, Some("1"), sql), None, "{driver:?} {sql}");
            }
            for sql in [
                "update low_priority `projects` set `name` = 'x' where `id` = 'globex.01jf'",
                "delete quick from `projects` where `id` = 'globex.01jf'",
            ] {
                let stopped = by_key(driver, Some("acme"), sql);
                assert_eq!(stopped, Some(Violation::OtherTenant), "{driver:?} {sql}");
            }
        }
    }

    #[test]
    fn a_table_statement_in_a_query_is_stopped() {
        for driver in [Driver::Postgres, Driver::MySql] {
            for sql in [
                "select id from projects where tenant_id = '1' union table projects",
                "table boards union all table projects",
                "select * from (table projects) as p where p.tenant_id = '1'",
            ] {
                for tenant in [Some("1"), None] {
                    let stopped = violation(driver, tenant, sql);
                    assert_eq!(stopped, Some(Violation::Unchecked), "{driver:?} {sql}");
                }
            }
            let other = "select id from projects where tenant_id = '1' union table boards";
            assert_eq!(violation(driver, Some("1"), other), None, "{driver:?}");
            let closed = Guard::new(Vec::new()).close("secrets");
            let sql = "select 1 union table secrets";
            assert_eq!(closed.closed(driver, sql), Some("secrets"), "{driver:?}");
        }
    }

    #[test]
    fn a_mariadb_comment_is_checked_as_the_sql_that_mariadb_runs() {
        for sql in [
            "select id from projects where tenant_id = '1' /*M! or 1 = 1 */",
            "select id from projects where tenant_id = '1' /*M!100100 or 1 = 1 */",
            "update projects set name = 'x' where tenant_id = '1' /*M! or 1 = 1 */",
        ] {
            for tenant in [Some("1"), None] {
                assert!(
                    violation(Driver::MariaDb, tenant, sql).is_some(),
                    "{tenant:?} {sql}"
                );
            }
            assert_eq!(violation(Driver::MySql, Some("1"), sql), None, "{sql}");
        }
        for sql in [
            "select id from projects where tenant_id = '1' /*M! and 1 = 1 */",
            "select id from projects where tenant_id = '1' and name = '/*M! or 1 = 1 */'",
        ] {
            assert_eq!(violation(Driver::MariaDb, Some("1"), sql), None, "{sql}");
        }
    }

    #[test]
    fn sql_that_can_run_sql_from_a_text_is_stopped_in_a_tenant() {
        let guard = Guard::new(vec![TenantTable::new("oracle_tickets").tenant_key()]);
        let check = |driver, sql: &str| guard.check(driver, sql, Location::caller(), Some("acme"));
        let unchecked = Err(Stopped {
            violation: Violation::Unchecked,
            table: "oracle_tickets".to_owned(),
            column: "tenant_id".to_owned(),
        });
        let mysql = [
            "prepare leak from @leak",
            "PREPARE leak FROM 'update oracle_' 'tickets set body = 1'",
            "set @leak = concat('update oracle_', 'tickets set body = 1'); prepare leak from @leak",
            "execute leak",
            "execute leak using @tenant",
            "/*!80000 prepare leak from @leak */",
            "call sys.execute_prepared_stmt(concat('update oracle_', 'tickets set body = 1'))",
            "create procedure leak() begin prepare leak from @leak; execute leak; end",
        ];
        let forms = [
            (Driver::Postgres, r#"select id from U&"oracle\005ftickets""#),
            (
                Driver::Postgres,
                r#"update U&"oracle\005ftickets" set body = 'x'"#,
            ),
            (
                Driver::Postgres,
                "select table_to_xml('oracle_' || 'tickets', true, false, '')",
            ),
            (
                Driver::Postgres,
                "select query_to_xml('select subject from oracle_' || 'tickets', true, false, '')::text",
            ),
            (
                Driver::Postgres,
                "do $$ begin execute 'update oracle_' || 'tickets set body = ''x'''; end $$",
            ),
            (
                Driver::Postgres,
                "DO LANGUAGE plpgsql $leak$ BEGIN PERFORM 1; END $leak$",
            ),
            (
                Driver::Postgres,
                "/* a block */ do $$ begin perform 1; end $$",
            ),
            (Driver::Postgres, "select 1; do $$ begin perform 1; end $$"),
            (Driver::Postgres, "prepare leak(text) as select 1"),
            (Driver::Postgres, "execute leak('globex')"),
            (Driver::Postgres, "explain analyze execute leak('globex')"),
            (
                Driver::Postgres,
                "explain (analyze, verbose) execute leak('globex')",
            ),
            (
                Driver::Postgres,
                "create table copied as execute leak('globex')",
            ),
            (
                Driver::Postgres,
                "select * from pg_catalog.query_to_xml('select 1', true, false, '')",
            ),
            (
                Driver::Postgres,
                r#"select "TABLE_TO_XML"('oracle_' || 'tickets', true, false, '')"#,
            ),
            (
                Driver::MariaDb,
                "execute immediate concat('update oracle_', 'tickets set body = 1')",
            ),
            (Driver::MariaDb, "/*M! prepare leak from @leak */"),
        ];
        let mysql = mysql
            .into_iter()
            .flat_map(|sql| [(Driver::MySql, sql), (Driver::MariaDb, sql)]);
        for (driver, sql) in forms.into_iter().chain(mysql) {
            assert_eq!(check(driver, sql), unchecked, "{driver:?} {sql}");
        }
        for name in POSTGRES_RUNS_TEXT {
            let sql = format!("select * from {name}('select 1')");
            assert_eq!(check(Driver::Postgres, &sql), unchecked, "{sql}");
        }
    }

    #[test]
    fn sql_that_runs_no_sql_from_a_text_passes_in_a_tenant() {
        let named = "select id from projects where tenant_id = '1'";
        let each_driver = DRIVERS.map(|driver| (driver, named));
        for (driver, sql) in each_driver.into_iter().chain([
            (
                Driver::Postgres,
                r#"insert into "projects" ("tenant_id", "slug") values ('1', 'a') on conflict ("tenant_id", "slug") do update set "slug" = "excluded"."slug""#,
            ),
            (
                Driver::Postgres,
                r#"insert into "projects" ("tenant_id") values ('1') on conflict do nothing"#,
            ),
            (
                Driver::Postgres,
                "select execute_at, prepared_at, do_by from projects where tenant_id = '1'",
            ),
            (
                Driver::Postgres,
                r#"select "execute", "prepare", "do" from projects where tenant_id = '1'"#,
            ),
            (
                Driver::Postgres,
                "select 'do $$ begin end $$', 'execute leak' from projects where tenant_id = '1'",
            ),
            (
                Driver::Postgres,
                "select 1 /* execute leak */ -- prepare leak",
            ),
            (Driver::Postgres, "select 1 as prepare"),
            (
                Driver::Postgres,
                "create trigger touch before update on users for each row execute function touch()",
            ),
            (
                Driver::Postgres,
                "create trigger touch before update on users for each row when (old.name <> new.name) execute procedure touch()",
            ),
            (Driver::Postgres, "grant execute on function touch() to app"),
            (Driver::Postgres, "deallocate leak"),
            (Driver::Postgres, r#"select a&"b", u & "b", u&b from users"#),
            (Driver::MySql, "do sleep(0)"),
            (Driver::MariaDb, "do 1"),
            (Driver::MySql, "deallocate prepare leak"),
            (Driver::MariaDb, "grant execute on procedure touch to app"),
            (
                Driver::MySql,
                "select `execute`, execute_at from projects where tenant_id = '1'",
            ),
            (Driver::MySql, r#"select u&"b" from users"#),
            (
                Driver::Sqlite,
                "select query_to_xml('select 1', true, false, '')",
            ),
            (Driver::Sqlite, r#"select u&"b" from users"#),
        ]) {
            assert_eq!(violation(driver, Some("1"), sql), None, "{driver:?} {sql}");
        }
    }

    #[test]
    fn sql_from_a_text_passes_with_no_tenant_or_no_tenant_table() {
        let block = "do $$ begin execute 'update oracle_' || 'tickets set body = ''x'''; end $$";
        for (driver, sql) in [
            (Driver::Postgres, block),
            (Driver::Postgres, r#"select id from U&"oracle\005ftickets""#),
            (Driver::MySql, "prepare leak from @leak"),
            (Driver::MariaDb, "execute leak"),
        ] {
            assert_eq!(violation(driver, None, sql), None, "{driver:?} {sql}");
        }
        let no_tenant_table = Guard::new(Vec::new()).close("oracle_tickets");
        let passed = no_tenant_table.inspect(Driver::Postgres, block, Some("1"), None);
        assert!(matches!(passed, Ok(None)));
    }

    #[test]
    fn sql_from_a_text_names_the_tenant_table_that_its_text_names_or_the_first() {
        let tasks = TenantTable::new("tasks").column("team_id");
        let guard = Guard::new(vec!["projects".into(), tasks]);
        let stopped = |driver, sql: &str| {
            let stopped = guard.check(driver, sql, Location::caller(), Some("1"));
            stopped.map_err(|stopped| (stopped.violation, stopped.table, stopped.column))
        };
        let unchecked = |table: &str, column: &str| {
            Err((Violation::Unchecked, table.to_owned(), column.to_owned()))
        };
        let block = "do $$ begin update tasks set name = 'x'; end $$";
        assert_eq!(
            stopped(Driver::Postgres, block),
            unchecked("tasks", "team_id")
        );
        let prepared = "prepare leak from @leak";
        assert_eq!(
            stopped(Driver::MySql, prepared),
            unchecked("projects", "tenant_id")
        );
    }

    #[test]
    fn a_statement_that_starts_with_use_or_attach_moves_the_connection() {
        for (driver, sql) in [
            (Driver::MySql, "use tenant_globex"),
            (Driver::MariaDb, "USE `tenant_globex`"),
            (Driver::MySql, " \n\tUse tenant_globex"),
            (Driver::MySql, "/* globex */ use tenant_globex"),
            (Driver::MySql, "-- globex\nuse tenant_globex"),
            (Driver::MariaDb, "# globex\nuse tenant_globex"),
            (Driver::MySql, "select 1; use tenant_globex; select 2"),
            (Driver::MariaDb, "select ';';use tenant_globex"),
            (Driver::MySql, "/*! use tenant_globex */"),
            (Driver::MariaDb, "/*!80000 use tenant_globex */"),
            (Driver::MariaDb, "/*M! use tenant_globex */"),
            (Driver::MariaDb, "select 1; /*M!100100 use tenant_globex */"),
            (Driver::MySql, "select 'unterminated; use tenant_globex"),
            (
                Driver::Sqlite,
                "attach database 'tenant_globex.sqlite' as globex",
            ),
            (Driver::Sqlite, "ATTACH 'tenant_globex.sqlite' AS globex"),
            (
                Driver::Sqlite,
                "/* globex */ select 1;\n  attach 'tenant_globex.sqlite' as globex",
            ),
            (Driver::Sqlite, "select 'unterminated; attach"),
        ] {
            assert!(moves_the_connection(driver, sql), "{driver:?} {sql}");
        }
    }

    #[test]
    fn a_use_or_an_attach_that_starts_no_statement_moves_no_connection() {
        for (driver, sql) in [
            (Driver::MySql, "select user_id from projects"),
            (Driver::MariaDb, "select 'use tenant_globex'"),
            (Driver::MySql, "select `use` from projects"),
            (Driver::MySql, "select 1 /* use tenant_globex */"),
            (Driver::MySql, "-- use tenant_globex\nselect 1"),
            (Driver::MySql, "select 1; select ';use tenant_globex'"),
            (Driver::MySql, "/*M! use tenant_globex */"),
            (Driver::MySql, "select 'unterminated"),
            (
                Driver::MySql,
                "attach database 'tenant_globex.sqlite' as globex",
            ),
            (Driver::Sqlite, "use tenant_globex"),
            (Driver::Sqlite, "select attached from projects"),
            (Driver::Sqlite, "select 'attach'; detach database globex"),
            (Driver::Postgres, "use tenant_globex"),
        ] {
            assert!(!moves_the_connection(driver, sql), "{driver:?} {sql}");
        }
    }
}
