//! Fixed raw SQL that a parser can read differently from the database: comments, quoting, case,
//! schema-qualified names, aliases, `with`, nested selects, `returning`, and the forms of each
//! database. Each case runs as acme, and the oracle checks it.

use std::fmt;

#[expect(
    clippy::disallowed_types,
    reason = "the oracle sends fixed SQL of its own, with no value from outside the test"
)]
use laravel::db::AssertSqlSafe;
use laravel::db::Driver;
use laravel::testing::prelude::*;
use laravel_tenantry::{TenantKey, run};

use super::seed::{self, id};
use super::sql::{Dialect, Sql};
use super::{State, app, verdict};

/// The databases that a case runs on.
#[derive(Clone, Copy)]
pub enum On {
    Each,
    Postgres,
    /// MySQL and MariaDB.
    MySql,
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
            Self::Sqlite => driver == Driver::Sqlite,
            Self::PostgresAndSqlite => matches!(driver, Driver::Postgres | Driver::Sqlite),
        }
    }
}

/// A statement that runs as acme. `{acme}` and `{globex}` are keys of their first tickets,
/// `{new}` a new key of acme, `{other}` a new key of globex, and `{schema}` the schema or the
/// database of the central connection.
pub struct Case(pub On, pub &'static str);

/// Cases that the guard or the database must hold: each fails, or reaches acme's rows alone. The
/// open findings in `known.rs` have no case here.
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
    let statements: Vec<(Sql, bool)> = HELD
        .iter()
        .filter(|Case(on, _)| on.holds(driver))
        .map(|Case(_, sql)| (Sql::central(fill.fill(sql)), false))
        .collect();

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
        "{driver:?}: {} cases ran, {} stopped, {} leaked",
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
