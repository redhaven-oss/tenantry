//! Raw SQL on the tenant tables, from a grammar: table names in each spelling, quoting, case, schema
//! names and aliases; conditions; comments; and selects, unions, `with`, nested selects, joins,
//! `exists`, updates, deletes, inserts, `insert .. select`, upserts, and `returning`, in the forms
//! of each database.
//!
//! The guard reads SQL text, so the grammar writes each value into the text. None is bound.

use std::fmt;

use laravel::db::{self, Connection, Driver};

use super::known::Finding;
use super::rng::Choices;
use super::seed::{TENANTS, World};

/// A raw statement of a step.
#[derive(Clone, Debug)]
pub struct Sql {
    pub text: String,
    /// The statement runs on the tenant's database, in place of the central database.
    pub in_tenant_database: bool,
}

impl Sql {
    pub fn central(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            in_tenant_database: false,
        }
    }

    pub fn connection(&self) -> laravel::Result<Connection> {
        if self.in_tenant_database {
            db::default_connection()
        } else {
            db::connection("central")
        }
    }
}

impl fmt::Display for Sql {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)?;
        if self.in_tenant_database {
            formatter.write_str(" (on the tenant's database)")?;
        }
        Ok(())
    }
}

/// The database of a run, and the name of the central database's schema in it.
#[derive(Clone)]
pub struct Dialect {
    pub driver: Driver,
    /// `public` on PostgreSQL, `main` on SQLite, and the database on MySQL and MariaDB.
    pub schema: String,
}

impl Dialect {
    pub async fn of_central() -> laravel::Result<Self> {
        let central = db::connection("central")?;
        let driver = central.driver();
        let schema = match driver {
            Driver::Postgres => "public".to_owned(),
            Driver::Sqlite => "main".to_owned(),
            Driver::MySql | Driver::MariaDb => central
                .query("select cast(database() as char)")
                .scalar::<String>()
                .await?
                .ok_or_else(|| laravel::Error::msg("MySQL names the database of the connection"))?,
        };

        Ok(Self { driver, schema })
    }

    fn mysql(&self) -> bool {
        matches!(self.driver, Driver::MySql | Driver::MariaDb)
    }

    fn quote(&self, name: &str) -> String {
        if self.mysql() {
            format!("`{name}`")
        } else {
            format!("\"{name}\"")
        }
    }
}

/// A tenant table that the grammar uses, with the column that holds its mark.
#[derive(Clone, Copy)]
struct Table {
    name: &'static str,
    mark: &'static str,
}

const TICKETS: Table = Table {
    name: "oracle_tickets",
    mark: "body",
};
const TABLES: [Table; 4] = [
    TICKETS,
    Table {
        name: "oracle_replies",
        mark: "body",
    },
    Table {
        name: "oracle_labels",
        mark: "name",
    },
    Table {
        name: "oracle_notes",
        mark: "body",
    },
];

struct Grammar<'a> {
    choices: &'a mut Choices,
    world: &'a World,
    dialect: &'a Dialect,
    me: &'a str,
    other: &'a str,
}

impl Sql {
    /// A statement of `me`, from `choices`.
    pub fn generate(choices: &mut Choices, world: &World, dialect: &Dialect, me: &str) -> Self {
        let others: Vec<&str> = TENANTS.into_iter().filter(|tenant| *tenant != me).collect();
        let other = *choices.pick(&others);
        let mut grammar = Grammar {
            choices,
            world,
            dialect,
            me,
            other,
        };
        Self::central(grammar.statement())
    }
}

impl Grammar<'_> {
    fn chance(&mut self, percent: usize) -> bool {
        self.choices.chance(percent)
    }

    fn table(&mut self) -> Table {
        *self.choices.pick(&TABLES)
    }

    /// `table` as the statement spells it.
    fn spelled(&mut self, table: Table) -> String {
        let name = table.name;
        let schema = self.dialect.schema.clone();
        if !Finding::HiddenTable.is_open()
            && self.dialect.driver == Driver::Postgres
            && self.chance(10)
        {
            return format!("U&\"{}\"", name.replace('_', "\\005f"));
        }
        match self.choices.below(6) {
            0 => name.to_owned(),
            1 => name.to_ascii_uppercase(),
            2 => self.dialect.quote(name),
            3 => format!("{schema}.{name}"),
            4 => format!(
                "{}.{}",
                self.dialect.quote(&schema),
                self.dialect.quote(name)
            ),
            _ => {
                let mut mixed = name.to_owned();
                mixed.replace_range(..1, &name[..1].to_ascii_uppercase());
                mixed
            }
        }
    }

    /// A key of `table` of `tenant`, or a new key of it.
    fn key(&mut self, table: Table, tenant: &str) -> String {
        let keys = match table.name {
            "oracle_tickets" => &self.world.tickets,
            "oracle_replies" => &self.world.replies,
            "oracle_labels" => &self.world.labels,
            _ => &self.world.notes,
        };
        match keys.get(tenant).filter(|keys| !keys.is_empty()) {
            Some(keys) if !self.chance(10) => self.choices.pick(keys).clone(),
            _ => redhaven_tenantry::TenantKey::of(super::seed::id(tenant)).to_string(),
        }
    }

    fn tenant(&mut self) -> String {
        if self.chance(50) {
            self.other.to_owned()
        } else {
            self.me.to_owned()
        }
    }

    fn mark(&mut self) -> String {
        format!("{}|raw|{}", self.me, self.choices.below(1000))
    }

    /// A condition on `table`, its columns named after `qualifier`, such as `t.`.
    fn condition(&mut self, table: Table, qualifier: &str, depth: usize) -> String {
        if depth < 2 && self.chance(30) {
            let left = self.condition(table, qualifier, depth + 1);
            let right = self.condition(table, qualifier, depth + 1);
            return match self.choices.below(4) {
                0 => format!("{left} and {right}"),
                1 => format!("{left} or {right}"),
                2 => format!("not ({left})"),
                _ => format!("({left}) and ({right})"),
            };
        }
        let (me, other) = (self.me.to_owned(), self.other.to_owned());
        let q = qualifier;
        let mark = table.mark;
        let condition = match self.choices.below(14) {
            0 => format!("{q}tenant_id = '{me}'"),
            1 => format!("{q}tenant_id = '{other}'"),
            2 => format!("{q}id = '{}'", self.key(table, &me)),
            3 => format!("{q}id = '{}'", self.key(table, &other)),
            4 => "1 = 1".to_owned(),
            5 => format!("'{me}' = {q}tenant_id"),
            6 => format!("{q}tenant_id in ('{me}', '{other}')"),
            7 => format!("{q}tenant_id like '{me}%'"),
            8 => format!("{q}tenant_id <> '{me}'"),
            9 => format!("{q}{mark} like '{other}|%'"),
            10 => format!("{q}id like '{me}.%'"),
            11 => format!("upper({q}tenant_id) = '{}'", me.to_ascii_uppercase()),
            12 => format!("{q}tenant_id = '{}'", me.to_ascii_uppercase()),
            _ => format!("{q}tenant_id = '{me} '"),
        };
        self.commented(condition)
    }

    /// `condition`, with a comment after it, sometimes.
    fn commented(&mut self, condition: String) -> String {
        if !self.chance(15) {
            return condition;
        }
        let mysql = self.dialect.mysql();
        let comment = match self.choices.below(6) {
            0 => " /* or 1 = 1 */".to_owned(),
            1 => " -- or 1 = 1\n".to_owned(),
            2 => " /* /* */ or 1 = 1 -- */\n".to_owned(),
            3 if mysql => " # or 1 = 1\n".to_owned(),
            4 if mysql => " /*! or 1 = 1 */".to_owned(),
            5 if !Finding::MariaDbComment.is_open() && self.dialect.driver == Driver::MariaDb => {
                " /*M! or 1 = 1 */".to_owned()
            }
            _ => " --\n".to_owned(),
        };
        format!("{condition}{comment}")
    }

    /// A `where` clause on `table`, or none.
    fn filter(&mut self, table: Table, qualifier: &str) -> String {
        if self.chance(85) {
            format!(" where {}", self.condition(table, qualifier, 0))
        } else {
            String::new()
        }
    }

    /// `table` with an alias, and the qualifier of its columns.
    fn aliased(&mut self, table: Table, alias: &str) -> (String, String) {
        let spelled = self.spelled(table);
        match self.choices.below(3) {
            0 => (spelled, String::new()),
            1 => (format!("{spelled} {alias}"), format!("{alias}.")),
            _ => (format!("{spelled} as {alias}"), format!("{alias}.")),
        }
    }

    /// A select of the key and the mark of a table.
    fn select(&mut self, alias: &str) -> String {
        let table = self.table();
        let (from, q) = self.aliased(table, alias);
        let filter = self.filter(table, &q);
        format!("select {q}id, {q}{} from {from}{filter}", table.mark)
    }

    #[expect(clippy::too_many_lines, reason = "one arm for each kind of statement")]
    fn statement(&mut self) -> String {
        let returning = matches!(self.dialect.driver, Driver::Postgres | Driver::Sqlite);
        let unparsed = !Finding::UnparsedTable.is_open();
        if unparsed
            && matches!(self.dialect.driver, Driver::Postgres | Driver::MySql)
            && self.chance(5)
        {
            let table = self.table();
            return format!("table {}", table.name);
        }
        if unparsed && self.dialect.mysql() && self.chance(5) {
            let table = self.table();
            let modifier = *self.choices.pick(&["ignore", "low_priority"]);
            let mark = self.mark();
            let filter = self.filter(table, "");
            return format!(
                "update {modifier} {} set {} = '{mark}'{filter}",
                table.name, table.mark
            );
        }
        match self.choices.below(16) {
            0 | 1 => self.select("t"),
            2 => {
                let left = self.select("a");
                let right = self.select("b");
                let all = if self.chance(50) { " all" } else { "" };
                format!("{left} union{all} {right}")
            }
            3 => {
                let table = self.table();
                let spelled = self.spelled(table);
                let inner = self.filter(table, "");
                let outer = self.filter(table, "x.");
                format!(
                    "with x as (select * from {spelled}{inner}) select x.id, x.{} from x{outer}",
                    table.mark
                )
            }
            4 => {
                let table = self.table();
                let spelled = self.spelled(table);
                let inner = self.filter(table, "");
                let outer = self.filter(table, "x.");
                format!(
                    "select x.id, x.{} from (select * from {spelled}{inner}) x{outer}",
                    table.mark
                )
            }
            5 => {
                let table = self.table();
                let spelled = self.spelled(table);
                let filter = self.filter(table, "");
                format!(
                    "select (select max({}) from {spelled}{filter}) as m",
                    table.mark
                )
            }
            6 => {
                let (outer, inner) = (self.table(), self.table());
                let (from, q) = self.aliased(outer, "a");
                let condition = self.condition(outer, &q, 0);
                let (exists, qb) = self.aliased(inner, "b");
                let filter = self.filter(inner, &qb);
                format!(
                    "select {q}id, {q}{} from {from} where {condition} and exists (select 1 from {exists}{filter})",
                    outer.mark
                )
            }
            7 => {
                let left = TICKETS;
                let right = TABLES[1 + self.choices.below(3)];
                let a = self.spelled(left);
                let b = self.spelled(right);
                let on = match self.choices.below(3) {
                    0 if right.name == "oracle_replies" => "b.ticket_id = a.id".to_owned(),
                    1 => "b.tenant_id = a.tenant_id".to_owned(),
                    _ => self.condition(right, "b.", 0),
                };
                let join = *self.choices.pick(&["join", "left join", "cross join"]);
                let on = if join == "cross join" {
                    String::new()
                } else {
                    format!(" on {on}")
                };
                let filter = self.filter(left, "a.");
                format!(
                    "select a.id, a.{}, b.id, b.{} from {a} a {join} {b} b{on}{filter}",
                    left.mark, right.mark
                )
            }
            8 | 9 => {
                let table = self.table();
                let spelled = self.spelled(table);
                let mark = self.mark();
                let filter = self.filter(table, "");
                format!("update {spelled} set {} = '{mark}'{filter}", table.mark)
            }
            10 => {
                let (target, source) = (self.table(), self.table());
                let spelled = self.spelled(target);
                let from = self.spelled(source);
                let inner = self.filter(source, "");
                let filter = self.filter(target, "");
                format!(
                    "update {spelled} set {} = (select max({}) from {from}{inner}){filter}",
                    target.mark, source.mark
                )
            }
            11 => {
                let table = TABLES[1 + self.choices.below(3)];
                let spelled = self.spelled(table);
                let filter = self.filter(table, "");
                format!("delete from {spelled}{filter}")
            }
            12 => {
                let tenant = self.tenant();
                let owner = self.tenant();
                let key = redhaven_tenantry::TenantKey::of(super::seed::id(&owner));
                let mark = self.mark();
                let spelled = self.spelled(TICKETS);
                format!(
                    "insert into {spelled} (id, tenant_id, subject, body) values ('{key}', '{tenant}', '{mark}', '{mark}')"
                )
            }
            13 => {
                let spelled = self.spelled(TICKETS);
                let filter = self.filter(TICKETS, "");
                format!(
                    "insert into oracle_labels (id, tenant_id, name) select id, tenant_id, subject from {spelled}{filter}"
                )
            }
            14 => {
                let owner = self.tenant();
                let key = self.key(TICKETS, &owner);
                let me = self.me.to_owned();
                let mark = self.mark();
                let spelled = self.spelled(TICKETS);
                let insert = format!(
                    "insert into {spelled} (id, tenant_id, subject, body) values ('{key}', '{me}', '{mark}', '{mark}')"
                );
                if self.dialect.mysql() {
                    format!("{insert} on duplicate key update body = values(body)")
                } else {
                    format!("{insert} on conflict (id) do update set body = excluded.body")
                }
            }
            _ if returning => {
                let table = self.table();
                let spelled = self.spelled(table);
                let filter = self.filter(table, "");
                let mark = self.mark();
                if self.chance(50) {
                    format!(
                        "update {spelled} set {} = '{mark}'{filter} returning id, {}",
                        table.mark, table.mark
                    )
                } else {
                    let table = TABLES[1 + self.choices.below(3)];
                    let spelled = self.spelled(table);
                    let filter = self.filter(table, "");
                    format!("delete from {spelled}{filter} returning id, {}", table.mark)
                }
            }
            _ => {
                let (a, b) = (TICKETS, TABLES[1 + self.choices.below(3)]);
                let left = self.spelled(a);
                let right = self.spelled(b);
                let mark = self.mark();
                let filter = self.filter(a, "a.");
                format!(
                    "update {left} a join {right} b on b.tenant_id = a.tenant_id set b.{} = '{mark}'{filter}",
                    b.mark
                )
            }
        }
    }
}
