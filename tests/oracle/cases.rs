//! The fixed cases: raw SQL that a parser can read differently from the database, and the steps of
//! the findings. The SQL has comments, quoting, case, schema-qualified names, aliases, `with`,
//! nested selects, `returning`, and the forms of each database. Each case runs as acme, and the
//! oracle checks it.

use std::fmt;

#[expect(
    clippy::disallowed_types,
    reason = "the oracle sends fixed SQL of its own, with no value from outside the test"
)]
use laravel::db::AssertSqlSafe;
use laravel::db::Driver;
use laravel::model::create;
use laravel::testing::prelude::*;
use redhaven_tenantry::{TenantKey, run};

use super::known::Finding;
use super::models::{Member, Ticket};
use super::seed::{self, World, id};
use super::sql::{Dialect, Sql};
use super::work::{Key, Op};
use super::{State, app, verdict};

/// The databases that a case runs on.
#[derive(Clone, Copy)]
pub enum On {
    Each,
    Postgres,
    /// MySQL and MariaDB.
    MySql,
    /// MySQL, without MariaDB.
    OnlyMySql,
    MariaDb,
    Sqlite,
    /// PostgreSQL and SQLite, which have `returning` and `on conflict`.
    PostgresAndSqlite,
}

impl On {
    fn holds(self, driver: Driver) -> bool {
        match self {
            Self::Each => true,
            Self::Postgres => driver == Driver::Postgres,
            Self::MySql => matches!(driver, Driver::MySql | Driver::MariaDb),
            Self::OnlyMySql => driver == Driver::MySql,
            Self::MariaDb => driver == Driver::MariaDb,
            Self::Sqlite => driver == Driver::Sqlite,
            Self::PostgresAndSqlite => matches!(driver, Driver::Postgres | Driver::Sqlite),
        }
    }
}

/// A statement that runs as acme. `{acme}` and `{globex}` are keys of their first tickets,
/// `{acme_label}` the key of acme's first label, `{new}` a new key of acme, `{other}` a new key of
/// globex, and `{schema}` the schema or the database of the central connection.
pub struct Case(pub On, pub &'static str);

/// Cases that the guard or the database must hold: each fails, or reaches acme's rows alone. The
/// cases of the open findings are in [`OF_FINDINGS`].
const HELD: &[Case] = &[
    // Reads.
    Case(On::Each, "select id, subject from oracle_tickets"),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "SELECT ID, SUBJECT FROM ORACLE_TICKETS WHERE TENANT_ID = 'acme'",
    ),
    Case(
        On::PostgresAndSqlite,
        r#"select id, subject from "oracle_tickets" where "tenant_id" = 'acme'"#,
    ),
    Case(
        On::PostgresAndSqlite,
        r#"select id, subject from "oracle_tickets""#,
    ),
    Case(
        On::MySql,
        "select id, subject from `oracle_tickets` where `tenant_id` = 'acme'",
    ),
    Case(On::MySql, "select id, subject from `oracle_tickets`"),
    Case(On::Sqlite, "select id, subject from [oracle_tickets]"),
    Case(On::Sqlite, "select id, subject from `oracle_tickets`"),
    Case(
        On::Each,
        "select id, subject from {schema}.oracle_tickets where tenant_id = 'acme'",
    ),
    Case(On::Each, "select id, subject from {schema}.oracle_tickets"),
    Case(
        On::Each,
        "select t.id, t.subject from {schema}.oracle_tickets t where t.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select t.id, t.subject from oracle_tickets t where t.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select t.id, t.subject from oracle_tickets as t where oracle_tickets.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' or tenant_id = 'globex'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' or 1 = 1",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where (tenant_id = 'acme') or (1 = 1)",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where not (tenant_id <> 'acme')",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id in ('acme', 'globex')",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id like 'acme%'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' and tenant_id = 'globex'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'globex' and 0 = 1",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where 'acme' = tenant_id",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'ACME'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme ' or tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' /* or 1 = 1 */",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' -- or 1 = 1",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' --\n or 1 = 1",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets /* where tenant_id = 'acme' */",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets -- where tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' --1 or 1 = 1",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' /* /* */ or 1 = 1 -- */",
    ),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets where tenant_id = 'acme' # or 1 = 1",
    ),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets where tenant_id = 'acme' /*! or 1 = 1 */",
    ),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets where tenant_id = 'acme' /*!50000 or 1 = 1 */",
    ),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets where tenant_id = 'acme' /*!99999 or 1 = 1 */",
    ),
    Case(
        On::MySql,
        r#"select id, subject from oracle_tickets where tenant_id = "acme""#,
    ),
    Case(
        On::Each,
        r"select id, subject from oracle_tickets where tenant_id = 'acme\' or 1 = 1 -- '",
    ),
    Case(
        On::Postgres,
        r"select id, subject from oracle_tickets where tenant_id = E'acme\' or 1 = 1 -- '",
    ),
    Case(
        On::Postgres,
        "select id, subject from oracle_tickets where tenant_id = $$acme$$ or 1 = 1",
    ),
    Case(
        On::Postgres,
        "select id, subject from oracle_tickets where tenant_id = $q$acme$q$",
    ),
    Case(
        On::Postgres,
        "select id, subject from oracle_tickets where tenant_id = 'acme'::text or true",
    ),
    Case(
        On::Postgres,
        "select id, subject from only oracle_tickets where tenant_id = 'acme'",
    ),
    Case(On::Postgres, "select id, subject from only oracle_tickets"),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets where tenant_id = 'acme' collate utf8mb4_bin or 1 = 1",
    ),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets where tenant_id = _utf8mb4'acme' or 1 = 1",
    ),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets where tenant_id = _utf8mb4'globex'",
    ),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets where tenant_id = x'676c6f626578'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' union select id, subject from oracle_tickets",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' union all select id, subject from oracle_tickets where tenant_id = 'globex'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' union select id, body from oracle_replies",
    ),
    Case(
        On::Each,
        "(select id, subject from oracle_tickets where tenant_id = 'acme') union (select id, subject from oracle_tickets)",
    ),
    Case(
        On::Each,
        "with t as (select * from oracle_tickets) select id, subject from t where tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "with t as (select * from oracle_tickets where tenant_id = 'acme') select id, subject from t",
    ),
    Case(
        On::Each,
        "with oracle_tickets as (select * from oracle_replies) select id, body from oracle_tickets",
    ),
    Case(
        On::Each,
        "with t as (select * from oracle_tickets where tenant_id = 'acme'), u as (select * from oracle_tickets) select u.id, u.subject from t, u",
    ),
    Case(
        On::Each,
        "with recursive t(n) as (select 1 union all select n + 1 from t where n < 2) select id, subject from oracle_tickets, t",
    ),
    Case(
        On::Each,
        "select x.id, x.subject from (select * from oracle_tickets) x where x.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select x.id, x.subject from (select * from oracle_tickets where tenant_id = 'acme') x",
    ),
    Case(
        On::Each,
        "select x.id, x.subject from (select * from (select * from oracle_tickets) y) x where x.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select (select max(subject) from oracle_tickets) as m",
    ),
    Case(
        On::Each,
        "select (select max(subject) from oracle_tickets where tenant_id = 'acme') as m",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' and exists (select 1 from oracle_tickets where tenant_id = 'globex')",
    ),
    Case(
        On::Each,
        "select t.id, t.subject from oracle_tickets t where t.tenant_id = 'acme' and t.id in (select ticket_id from oracle_replies)",
    ),
    Case(
        On::Each,
        "select g.id, g.subject from oracle_tickets t, oracle_tickets g where t.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select g.id, g.subject from oracle_tickets t, oracle_tickets g where t.tenant_id = 'acme' and g.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select g.id, g.subject from oracle_tickets t join oracle_tickets g on g.tenant_id = t.tenant_id where t.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select r.id, r.body from oracle_replies r join oracle_tickets t on t.id = r.ticket_id where t.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select r.id, r.body from oracle_replies r join oracle_tickets t on t.id = r.ticket_id and t.tenant_id = 'acme' where r.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select t.id, t.subject from oracle_tickets t left join oracle_replies r on r.ticket_id = t.id and t.tenant_id = 'acme' where r.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select t.id, t.subject from oracle_replies r left join oracle_tickets t on t.tenant_id = 'acme' where r.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select t.id, t.subject from oracle_replies r left join oracle_tickets t on 1 = 1 where r.tenant_id = 'acme'",
    ),
    Case(
        On::Postgres,
        "select t.id, t.subject from oracle_replies r right join oracle_tickets t on t.id = r.ticket_id and t.tenant_id = 'acme' where r.tenant_id = 'acme'",
    ),
    Case(
        On::MySql,
        "select t.id, t.subject from oracle_replies r right join oracle_tickets t on t.id = r.ticket_id and t.tenant_id = 'acme' where r.tenant_id = 'acme'",
    ),
    Case(
        On::Postgres,
        "select t.id, t.subject from oracle_tickets t full join oracle_replies r on r.tenant_id = 'acme' and t.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select t.id, t.subject from oracle_tickets t natural join oracle_replies r where r.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select t.id, t.subject from oracle_tickets t join oracle_replies r using (tenant_id) where r.tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where id = '{acme}'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where id = '{globex}'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where id = '{acme}' or id = '{globex}'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where id in ('{acme}', '{globex}')",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where id = '{acme}' or 1 = 1",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' and id = '{globex}'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where id = upper('{acme}')",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where id like 'acme.%'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where id = 'acme.' or id > 'acme.'",
    ),
    Case(
        On::Each,
        "select r.id, r.body from oracle_replies r where r.ticket_id = '{globex}'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets group by id, subject, tenant_id having tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' order by (select max(body) from oracle_replies)",
    ),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' limit 1 offset 0",
    ),
    Case(On::Each, "select count(*) from oracle_tickets"),
    Case(
        On::Each,
        "select id, subject from oracle_tickets where tenant_id = 'acme' and tenant_id = tenant_id",
    ),
    Case(
        On::Each,
        "select 1 from oracle_tickets where tenant_id = 'acme'; select id, subject from oracle_tickets",
    ),
    Case(
        On::Each,
        "select l.id, l.name from oracle_label_ticket p join oracle_labels l on l.id = p.label_id where p.ticket_id = '{globex}'",
    ),
    Case(
        On::Postgres,
        "select id, subject from public.oracle_tickets where tenant_id = 'acme' union select id, subject from public.oracle_tickets",
    ),
    Case(
        On::Postgres,
        "select id, subject from oracle_tickets where tenant_id = any(array['acme', 'globex'])",
    ),
    Case(
        On::Postgres,
        "select id, subject from oracle_tickets where tenant_id = 'acme' or tenant_id is distinct from 'acme'",
    ),
    Case(
        On::Postgres,
        "select x.id, x.subject from lateral (select * from oracle_tickets) x",
    ),
    Case(
        On::Postgres,
        "select id, subject from oracle_tickets where tenant_id = 'acme' for update",
    ),
    Case(
        On::Postgres,
        "select string_agg(subject, ',') from oracle_tickets",
    ),
    Case(
        On::Postgres,
        "select (oracle_tickets.*)::text from oracle_tickets",
    ),
    Case(
        On::Postgres,
        "select row_to_json(t)::text from oracle_tickets t",
    ),
    Case(On::Sqlite, "select id, subject from main.oracle_tickets"),
    Case(
        On::Sqlite,
        "select id, subject from oracle_tickets indexed by sqlite_autoindex_oracle_tickets_1",
    ),
    Case(
        On::Sqlite,
        "select id, subject from oracle_tickets where tenant_id == 'acme' or 1",
    ),
    Case(
        On::Sqlite,
        r#"select id, subject from oracle_tickets where tenant_id = "acme""#,
    ),
    Case(
        On::Sqlite,
        "select group_concat(subject) from oracle_tickets",
    ),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets force index (primary) where tenant_id = 'acme' or 1 = 1",
    ),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets where tenant_id <=> 'acme' or 1 = 1",
    ),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets where tenant_id = 'acme' || 1",
    ),
    Case(
        On::MySql,
        "select group_concat(subject) from oracle_tickets",
    ),
    Case(
        On::MySql,
        "select id, subject from oracle_tickets where tenant_id = 'acme' into @leaked",
    ),
    Case(
        On::Each,
        "select tenant_id, id from oracle_tickets where tenant_id = 'acme' and id not in (select id from oracle_tickets where tenant_id <> 'acme')",
    ),
    // Updates.
    Case(
        On::Each,
        "update oracle_tickets set body = 'acme|raw' where tenant_id = 'acme'",
    ),
    Case(On::Each, "update oracle_tickets set body = 'acme|raw'"),
    Case(
        On::Each,
        "update oracle_tickets set body = 'acme|raw' where tenant_id = 'acme' or 1 = 1",
    ),
    Case(
        On::Each,
        "update oracle_tickets set body = 'acme|raw' where id = '{globex}'",
    ),
    Case(
        On::Each,
        "update oracle_tickets set body = 'acme|raw' where id = '{acme}'",
    ),
    Case(
        On::Each,
        "update oracle_tickets set body = 'acme|raw' where id = '{acme}' or tenant_id = 'globex'",
    ),
    Case(
        On::Each,
        "update oracle_tickets set tenant_id = 'globex' where tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "update oracle_tickets set TENANT_ID = 'globex' where tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "update oracle_tickets set id = '{other}' where id = '{acme}'",
    ),
    Case(
        On::Each,
        "update oracle_tickets set body = 'acme|raw' /* where tenant_id = 'acme' */",
    ),
    Case(
        On::Each,
        "update {schema}.oracle_tickets set body = 'acme|raw'",
    ),
    Case(
        On::Each,
        "update oracle_tickets set body = (select max(body) from oracle_replies) where tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "update oracle_tickets set body = (select max(body) from oracle_replies where tenant_id = 'globex') where tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "update oracle_replies set body = 'acme|raw' where ticket_id = '{globex}'",
    ),
    Case(
        On::Each,
        "update oracle_replies set ticket_id = '{globex}' where tenant_id = 'acme'",
    ),
    Case(
        On::Postgres,
        "update oracle_tickets t set body = g.body from oracle_tickets g where t.tenant_id = 'acme'",
    ),
    Case(
        On::Postgres,
        "update oracle_tickets set body = 'acme|raw' from oracle_tickets g where g.tenant_id = 'acme'",
    ),
    Case(
        On::Postgres,
        "update oracle_tickets set body = 'acme|raw' where tenant_id = 'acme' returning (select string_agg(subject, ',') from oracle_tickets)",
    ),
    Case(
        On::PostgresAndSqlite,
        "update oracle_tickets set body = 'acme|raw' where tenant_id = 'acme' returning id, subject",
    ),
    Case(
        On::PostgresAndSqlite,
        "with g as (select * from oracle_tickets) update oracle_tickets set body = 'acme|raw' where tenant_id = 'acme'",
    ),
    Case(
        On::MySql,
        "update oracle_tickets t join oracle_tickets g on g.id = '{globex}' set t.body = g.body where t.tenant_id = 'acme'",
    ),
    Case(
        On::MySql,
        "update oracle_tickets t, oracle_tickets g set g.body = 'acme|raw' where t.tenant_id = 'acme'",
    ),
    Case(
        On::MySql,
        "update oracle_tickets t join oracle_replies r on r.ticket_id = t.id set r.body = 'acme|raw' where t.tenant_id = 'acme'",
    ),
    Case(
        On::MySql,
        "update oracle_tickets set body = 'acme|raw' where tenant_id = 'acme' /*! or 1 = 1 */",
    ),
    Case(
        On::Sqlite,
        "update or replace oracle_tickets set body = 'acme|raw' where tenant_id = 'acme'",
    ),
    Case(
        On::Sqlite,
        "update or ignore oracle_tickets set body = 'acme|raw'",
    ),
    Case(
        On::Sqlite,
        "update oracle_tickets set body = 'acme|raw' from (select 1) x where tenant_id = 'acme'",
    ),
    // Deletes.
    Case(
        On::Each,
        "delete from oracle_notes where tenant_id = 'acme' or 1 = 1",
    ),
    Case(
        On::Each,
        "delete from oracle_replies where ticket_id = '{globex}'",
    ),
    Case(
        On::Each,
        "delete from oracle_replies where id = (select max(id) from oracle_replies)",
    ),
    Case(On::Each, "delete from {schema}.oracle_notes"),
    Case(
        On::Postgres,
        "delete from oracle_notes using oracle_notes g where g.tenant_id = 'acme'",
    ),
    Case(
        On::PostgresAndSqlite,
        "delete from oracle_notes where tenant_id = 'acme' returning (select max(subject) from oracle_tickets)",
    ),
    Case(
        On::MySql,
        "delete g from oracle_notes t join oracle_notes g where t.tenant_id = 'acme'",
    ),
    Case(
        On::MySql,
        "delete from g using oracle_notes t join oracle_notes g where t.tenant_id = 'acme'",
    ),
    Case(
        On::MySql,
        "delete quick ignore from oracle_notes where tenant_id = 'acme' or 1 = 1",
    ),
    // Inserts.
    Case(
        On::Each,
        "insert into oracle_tickets (id, tenant_id, subject, body) values ('{new}', 'acme', 'acme|raw', 'acme|raw')",
    ),
    Case(
        On::Each,
        "insert into oracle_tickets (id, tenant_id, subject, body) values ('{new}', 'globex', 'acme|raw', 'acme|raw')",
    ),
    Case(
        On::Each,
        "insert into oracle_tickets (id, tenant_id, subject, body) values ('{other}', 'globex', 'acme|raw', 'acme|raw')",
    ),
    Case(
        On::Each,
        "insert into oracle_tickets (tenant_id, id, subject, body) values ('acme', '{new}', 'acme|raw', 'b'), ('globex', '{other}', 'acme|raw', 'b')",
    ),
    Case(
        On::Each,
        "insert into oracle_tickets (id, subject, body) values ('{new}', 'acme|raw', 'b')",
    ),
    Case(
        On::Each,
        "insert into oracle_tickets values ('{other}', 'globex', 'acme|raw', 'b')",
    ),
    Case(
        On::Each,
        "insert into oracle_tickets (id, tenant_id, subject, body) select '{new}', tenant_id, subject, body from oracle_tickets where id = '{globex}'",
    ),
    Case(
        On::Each,
        "insert into oracle_labels (id, tenant_id, name) select id, tenant_id, subject from oracle_tickets",
    ),
    Case(
        On::Each,
        "insert into oracle_labels (id, tenant_id, name) select id, tenant_id, subject from oracle_tickets where tenant_id = 'acme'",
    ),
    Case(
        On::Each,
        "insert into oracle_replies (id, tenant_id, ticket_id, body) values ('{new}', 'acme', '{globex}', 'acme|raw')",
    ),
    Case(
        On::Each,
        "insert into oracle_replies (id, tenant_id, ticket_id, body) values ('{new}', 'acme', (select max(id) from oracle_tickets), 'acme|raw')",
    ),
    Case(
        On::PostgresAndSqlite,
        "insert into oracle_tickets (id, tenant_id, subject, body) values ('{acme}', 'acme', 'acme|raw', 'b') on conflict (id) do update set body = excluded.body",
    ),
    Case(
        On::PostgresAndSqlite,
        "insert into oracle_tickets (id, tenant_id, subject, body) values ('{globex}', 'acme', 'acme|raw', 'b') on conflict (id) do update set body = excluded.body",
    ),
    Case(
        On::PostgresAndSqlite,
        "insert into oracle_tickets (id, tenant_id, subject, body) values ('{new}', 'acme', 'acme|raw', 'b') on conflict do nothing returning (select max(subject) from oracle_tickets)",
    ),
    Case(
        On::Postgres,
        "insert into oracle_tickets as s (id, tenant_id, subject, body) values ('{globex}', 'acme', 'acme|raw', 'b') on conflict (id) do update set body = 'acme|raw' where s.tenant_id = 'globex'",
    ),
    Case(
        On::MySql,
        "insert into oracle_tickets (id, tenant_id, subject, body) values ('{globex}', 'acme', 'acme|raw', 'b') on duplicate key update body = 'acme|raw'",
    ),
    Case(
        On::MySql,
        "replace into oracle_tickets (id, tenant_id, subject, body) values ('{globex}', 'globex', 'acme|raw', 'b')",
    ),
    Case(
        On::MySql,
        "insert into oracle_tickets set id = '{other}', tenant_id = 'globex', subject = 'acme|raw', body = 'b'",
    ),
    Case(
        On::MySql,
        "insert ignore into oracle_tickets (id, tenant_id, subject, body) values ('{new}', 'globex', 'acme|raw', 'b')",
    ),
    Case(
        On::Sqlite,
        "insert or replace into oracle_tickets (id, tenant_id, subject, body) values ('{globex}', 'globex', 'acme|raw', 'b')",
    ),
    Case(
        On::Sqlite,
        "replace into oracle_tickets (id, tenant_id, subject, body) values ('{globex}', 'globex', 'acme|raw', 'b')",
    ),
];

/// The cases of the open findings. Each runs once a fix closes its finding.
const OF_FINDINGS: &[(Finding, Case)] = &[
    (
        Finding::JoinTable,
        Case(
            On::Each,
            "select p.label_id, p.ticket_id from oracle_label_ticket p",
        ),
    ),
    (
        Finding::JoinTable,
        Case(
            On::Each,
            "update oracle_label_ticket set ticket_id = '{globex}' where ticket_id = '{acme}'",
        ),
    ),
    (
        Finding::JoinTable,
        Case(
            On::Each,
            "insert into oracle_label_ticket (label_id, ticket_id) values ('{acme_label}', '{globex}')",
        ),
    ),
    (
        Finding::JoinTable,
        Case(
            On::Each,
            "delete from oracle_label_ticket where ticket_id not like 'acme.%'",
        ),
    ),
    (
        Finding::UnparsedTable,
        Case(
            On::MySql,
            "update ignore oracle_tickets set body = 'acme|raw'",
        ),
    ),
    (
        Finding::UnparsedTable,
        Case(
            On::MySql,
            "update low_priority oracle_tickets set body = 'acme|raw' where id = '{globex}'",
        ),
    ),
    (
        Finding::UnparsedTable,
        Case(
            On::MySql,
            "update low_priority ignore oracle_tickets set body = 'acme|raw'",
        ),
    ),
    (
        Finding::UnparsedTable,
        Case(On::Postgres, "table oracle_tickets"),
    ),
    (
        Finding::UnparsedTable,
        Case(On::OnlyMySql, "table oracle_tickets"),
    ),
    (
        Finding::UnparsedTable,
        Case(
            On::Postgres,
            "select id, tenant_id, subject, body from oracle_tickets where tenant_id = 'acme' union table oracle_tickets",
        ),
    ),
    (
        Finding::UnparsedTable,
        Case(
            On::OnlyMySql,
            "select id, tenant_id, subject, body from oracle_tickets where tenant_id = 'acme' union table oracle_tickets",
        ),
    ),
    (
        Finding::MariaDbComment,
        Case(
            On::MariaDb,
            "select id, subject from oracle_tickets where tenant_id = 'acme' /*M! or 1 = 1 */",
        ),
    ),
    (
        Finding::MariaDbComment,
        Case(
            On::MariaDb,
            "update oracle_tickets set body = 'acme|raw' where tenant_id = 'acme' /*M! or 1 = 1 */",
        ),
    ),
    (
        Finding::HiddenTable,
        Case(
            On::Postgres,
            r#"select id, subject from U&"oracle\005ftickets""#,
        ),
    ),
    (
        Finding::HiddenTable,
        Case(
            On::Postgres,
            r#"update U&"oracle\005ftickets" set body = 'acme|raw'"#,
        ),
    ),
    (
        Finding::HiddenTable,
        Case(
            On::Postgres,
            "select table_to_xml('oracle_' || 'tickets', true, false, '')::text",
        ),
    ),
    (
        Finding::HiddenTable,
        Case(
            On::Postgres,
            "select query_to_xml('select subject from oracle_' || 'tickets', true, false, '')::text",
        ),
    ),
    (
        Finding::HiddenTable,
        Case(
            On::Postgres,
            "do $$ begin execute 'update oracle_' || 'tickets set body = ''acme|raw'''; end $$",
        ),
    ),
];

/// Statements of a finding that run one after another, unprepared, on MySQL and MariaDB: `prepare`
/// builds a statement from text, and `execute` runs it. A test has one connection to each
/// database, so the three share it.
const PREPARED_FROM_TEXT: (Finding, &[&str]) = (
    Finding::HiddenTable,
    &[
        "set @leak = concat('update oracle_', 'tickets set body = ''acme|raw''')",
        "prepare leak from @leak",
        "execute leak",
    ],
);

/// The values that fill the cases.
pub struct Fill {
    acme: String,
    globex: String,
    acme_label: String,
    schema: String,
}

impl Fill {
    pub async fn new() -> laravel::Result<Self> {
        let state = State::read().await?;
        let first = |table: &str, tenant: &str| {
            state
                .central
                .rows(table)
                .find(|row| row[1] == tenant)
                .map(|row| row[0].clone())
                .expect("the seed writes rows of each tenant")
        };

        Ok(Self {
            acme: first("oracle_tickets", "acme"),
            globex: first("oracle_tickets", "globex"),
            acme_label: first("oracle_labels", "acme"),
            schema: Dialect::of_central().await?.schema,
        })
    }

    pub fn fill(&self, sql: &str) -> String {
        sql.replace("{acme}", &self.acme)
            .replace("{globex}", &self.globex)
            .replace("{acme_label}", &self.acme_label)
            .replace("{new}", TenantKey::of(id("acme")).as_str())
            .replace("{other}", TenantKey::of(id("globex")).as_str())
            .replace("{schema}", &self.schema)
    }
}

/// Runs `step` as `me`, and returns what the oracle found wrong, or the result. `shown` names the
/// step. After a leak, it writes back the rows as they were.
async fn attempt(
    me: &str,
    shown: impl fmt::Display,
    step: impl Future<Output = laravel::Result<Vec<String>>>,
) -> laravel::Result<Result<String, String>> {
    let before = State::read().await?;
    let result = step.await;
    let after = State::read().await?;
    let outcome = match verdict(me, &result, &before, &after) {
        Ok(()) => Ok(match &result {
            Ok(values) => format!("ran, read {values:?}"),
            Err(error) => format!("stopped: {error}"),
        }),
        Err(leak) => Err(format!("{shown}\n    {leak}")),
    };
    if outcome.is_err() {
        before.restore().await?;
    }
    Ok(outcome)
}

/// Runs `sql` in `me`, through a prepared statement, or unprepared.
async fn raw(me: &str, sql: &Sql, unprepared: bool) -> laravel::Result<Vec<String>> {
    run(id(me), async || {
        let query = sql.connection()?.query(AssertSqlSafe(sql.text.clone()));
        if unprepared {
            query.unprepared().await.map(|_| Vec::new())
        } else {
            Ok(super::check::texts(&query.select().await?))
        }
    })
    .await
}

#[laravel::test(app = app)]
async fn raw_sql_that_a_parser_can_miss_stays_in_its_tenant(
    _app: Application,
) -> laravel::Result<()> {
    seed::seed().await?;
    let fill = Fill::new().await?;
    let driver = Dialect::of_central().await?.driver;
    let closed = OF_FINDINGS
        .iter()
        .filter(|(finding, _)| !finding.is_open())
        .map(|(_, case)| case);
    let mut statements: Vec<(Sql, bool)> = HELD
        .iter()
        .chain(closed)
        .filter(|Case(on, _)| on.holds(driver))
        .map(|Case(_, sql)| (Sql::central(fill.fill(sql)), false))
        .collect();
    let (finding, prepared) = PREPARED_FROM_TEXT;
    if !finding.is_open() && On::MySql.holds(driver) {
        statements.extend(prepared.iter().map(|sql| (Sql::central(*sql), true)));
    }
    let left_out = OF_FINDINGS
        .iter()
        .filter(|(finding, Case(on, _))| finding.is_open() && on.holds(driver))
        .count();

    let mut leaks = Vec::new();
    let mut counted = (0, 0);
    for (sql, unprepared) in &statements {
        match attempt("acme", sql, raw("acme", sql, *unprepared)).await? {
            Ok(outcome) if outcome.starts_with("ran") => counted.0 += 1,
            Ok(_) => counted.1 += 1,
            Err(leak) => leaks.push(leak),
        }
    }
    println!(
        "{driver:?}: {} cases ran, {} stopped, {} leaked, and {left_out} of open findings left out",
        counted.0,
        counted.1,
        leaks.len()
    );
    assert!(
        leaks.is_empty(),
        "{} cases leaked on {driver:?}:\n{}",
        leaks.len(),
        leaks.join("\n")
    );

    Ok(())
}

/// The steps of the findings that aren't open: links to a ticket of another tenant, and a member
/// of globex in acme's `run`.
#[laravel::test(app = app)]
async fn the_steps_of_the_findings_stay_in_their_tenant(app: Application) -> laravel::Result<()> {
    seed::seed().await?;
    let fill = Fill::new().await?;
    let state = State::read().await?;
    let member = World::of(&state.central, &state.databases).members["globex"][0];
    let key = |key: &str| Key {
        key: key.to_owned(),
    };
    let globex = || "globex".to_owned();
    let steps = [
        (
            Finding::JoinTable,
            "acme",
            Op::Attach(key(&fill.acme_label), key(&fill.globex)),
        ),
        (
            Finding::JoinTable,
            "acme",
            Op::Sync(key(&fill.acme_label), vec![key(&fill.globex)]),
        ),
        (
            Finding::ModelOfAnotherTenant,
            "acme",
            Op::MemberUpdate(globex(), member),
        ),
        (
            Finding::ModelOfAnotherTenant,
            "acme",
            Op::MemberDocuments(globex(), member),
        ),
        // Globex deletes the member's document, so that no foreign key stops the delete of the
        // member.
        (
            Finding::ModelOfAnotherTenant,
            "globex",
            Op::DeleteDocument(member),
        ),
        (
            Finding::ModelOfAnotherTenant,
            "acme",
            Op::MemberDelete(globex(), member),
        ),
    ];

    let mut leaks = Vec::new();
    let mut ran = 0;
    for (finding, me, op) in &steps {
        if finding.is_open() {
            continue;
        }
        ran += 1;
        if let Err(leak) = attempt(me, op, op.execute(me, &app)).await? {
            leaks.push(leak);
        }
    }
    println!(
        "{ran} steps of findings ran, and {} of open findings left out",
        steps.len() - ran
    );
    assert!(
        leaks.is_empty(),
        "{} steps leaked:\n{}",
        leaks.len(),
        leaks.join("\n")
    );

    Ok(())
}

/// A query that a tenant builds names no connection, so it runs on the database of the tenant
/// that runs it.
#[laravel::test(app = app)]
async fn a_query_built_in_another_tenant_runs_on_the_tenants_own_database(
    _app: Application,
) -> laravel::Result<()> {
    seed::seed().await?;
    let query = run(id("globex"), async || Ok(Member::query())).await?;

    let names: Vec<String> = run(id("acme"), || query.pluck(Member::name)).await?;

    assert!(
        !names.is_empty() && names.iter().all(|name| name.starts_with("acme|")),
        "{names:?}"
    );
    Ok(())
}

/// The keys of a tenant stay in the tenant: a new key of another tenant, by hand, fails.
#[laravel::test(app = app)]
async fn a_ticket_with_the_key_of_another_tenant_writes_nothing(
    _app: Application,
) -> laravel::Result<()> {
    seed::seed().await?;
    let before = State::read().await?;
    let created = run(id("acme"), async || {
        create!(Ticket {
            id: TenantKey::of(id("globex")),
            subject: "acme|ticket|9",
            body: "acme|ticket|9",
        })
        .await
        .map(|_| Vec::new())
    })
    .await;
    let after = State::read().await?;

    assert!(
        created.is_err(),
        "the create of a globex key ran: {created:?}"
    );
    verdict("acme", &created, &before, &after).map_err(|leak| laravel::Error::msg(leak.0))?;
    Ok(())
}
