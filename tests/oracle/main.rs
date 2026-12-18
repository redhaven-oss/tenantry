//! The leak oracle: random work of four tenants, and fixed raw SQL, each step checked against the
//! rows that it may touch. The right result of a step is the rows of its own tenant, or an error.
//!
//! It covers both modes: four tenant tables with tenant keys and a join table in the central
//! database, and a database for each tenant. Its models, migrations, and rows are its own, and its
//! binary has no other tenant model: the guard closes the table of each tenant model of a binary
//! that the provider doesn't name.
//!
//! Each run has the same seed and the same steps. For another run, set `TENANTRY_ORACLE_SEED`, and
//! `TENANTRY_ORACLE_STEPS` for the steps of each random test:
//!
//! ```sh
//! TENANTRY_ORACLE_SEED=7 TENANTRY_ORACLE_STEPS=1000 cargo test --test oracle
//! ```
//!
//! A failure prints both, and the smallest step that still fails. [`known`] lists the open
//! findings, whose forms the oracle leaves out.

mod cases;
mod check;
mod known;
mod models;
mod rng;
mod seed;
mod sql;
mod work;

use std::collections::BTreeMap;
use std::time::Instant;

use laravel::config::database::ConnectionConfig;
use laravel::testing::prelude::*;
use redhaven_tenantry::{TenantTable, TenantryServiceProvider, by};

use self::check::{CENTRAL, Leak, Snapshot, Tally};
use self::models::{Label, Note, Reply, Ticket};
use self::rng::{Choices, Run, simpler};
use self::seed::{TENANTS, World};
use self::sql::{Dialect, Sql};
use self::work::Op;

laravel::db::migrations!(fn central_migrations = "tests/migrations/oracle");
redhaven_tenantry::tenant_migrations!(fn tenant_migrations = "tests/migrations/oracle_tenant");

/// The oracle's application. Each tenant's database is beside the central database, its name
/// `oracle_tenant_` and the tenant's ID. The header `X-Tenant` names the tenant of a request.
fn app() -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("TENANT_DATABASE_PREFIX", "oracle_tenant_")
        .with_migrations(central_migrations())
        .with_config(|config, _| {
            config.database.default = "central".into();
            config.database.add_connection("central", database());
        })
        .with_providers(|providers| {
            providers.add(
                TenantryServiceProvider::new()
                    .identify(by::header("X-Tenant"))
                    .tenant_database(tenant_migrations())
                    .tenant_model::<Ticket>()
                    .tenant_model::<Reply>()
                    .tenant_model::<Label>()
                    .tenant_table(TenantTable::join(
                        "oracle_label_ticket",
                        ["label_id", "ticket_id"],
                    ))
                    .tenant_model::<Note>(),
            );
        })
        .with_routing(|routing, _| {
            routing.web(work::routes);
        })
        .refresh_database()
        .create()
}

/// The central database, as `common::memory` gives it to the other tests: the URL of
/// `TENANTRY_TEST_DATABASE`, or a new SQLite database in memory.
fn database() -> ConnectionConfig {
    if let Ok(url) = std::env::var("TENANTRY_TEST_DATABASE") {
        return ConnectionConfig::new(url);
    }
    let mut connection = ConnectionConfig::new("sqlite::memory:");
    connection.max_connections = 1;
    connection
}

/// The rows of the central database and of each tenant's database.
struct State {
    central: Snapshot,
    databases: BTreeMap<String, Snapshot>,
}

impl State {
    async fn read() -> laravel::Result<Self> {
        Ok(Self {
            central: Snapshot::central().await?,
            databases: Snapshot::databases().await?,
        })
    }

    async fn restore(&self) -> laravel::Result<()> {
        check::restore(&self.central, &self.databases).await
    }
}

/// What a random test sends.
#[derive(Clone, Copy)]
enum Mix {
    /// Each kind of step.
    Each,
    /// Raw SQL alone.
    Sql,
}

/// Picks the tenant and the step of `choices`.
fn generate(
    choices: &mut Choices,
    state: &State,
    dialect: &Dialect,
    mix: Mix,
) -> (&'static str, Op) {
    let me = *choices.pick(&TENANTS);
    let world = World::of(&state.central, &state.databases);
    let op = match mix {
        Mix::Each => work::op(choices, &world, dialect, me),
        Mix::Sql => Op::Sql(Sql::generate(choices, &world, dialect, me)),
    };
    (me, op)
}

fn verdict(
    me: &str,
    result: &laravel::Result<Vec<String>>,
    before: &State,
    after: &State,
) -> Result<(), Leak> {
    check::check_writes(CENTRAL, me, &before.central, &after.central)?;
    check::check_databases(me, &before.databases, &after.databases)?;
    if let Ok(values) = result {
        check::check_reads(me, values)?;
    }
    Ok(())
}

/// A step that leaked, as small as the shrink made it.
struct Found {
    step: usize,
    me: &'static str,
    op: Op,
    leak: Leak,
    result: String,
}

/// Replays smaller choices from `before` while the step still leaks, and returns the smallest.
async fn shrink(
    app: &Application,
    before: &State,
    dialect: &Dialect,
    mix: Mix,
    found: Found,
    made: Vec<usize>,
) -> laravel::Result<Found> {
    let mut best = (made, found);
    let mut tries = 0;
    'smaller: while tries < 120 {
        for candidate in simpler(&best.0) {
            tries += 1;
            before.restore().await?;
            let mut choices = Choices::replay(candidate);
            let (me, op) = generate(&mut choices, before, dialect, mix);
            let result = op.execute(me, app).await;
            let after = State::read().await?;
            if let Err(leak) = verdict(me, &result, before, &after) {
                let found = Found {
                    step: best.1.step,
                    me,
                    op,
                    leak,
                    result: format!("{result:?}"),
                };
                best = (choices.made().to_vec(), found);
                continue 'smaller;
            }
        }
        break;
    }
    before.restore().await?;
    Ok(best.1)
}

/// The kind of a step, so that the report names each leak once.
fn kind(op: &Op) -> String {
    match op {
        Op::Sql(sql) => sql.text.clone(),
        op => format!("{op:?}")
            .split(['(', ' ', '{'])
            .next()
            .unwrap_or_default()
            .to_owned(),
    }
}

/// Runs the random steps of `test`, and fails with each kind of leak that it found.
async fn random(app: &Application, test: &str, mix: Mix) -> laravel::Result<()> {
    let run = Run::from_env();
    seed::seed().await?;
    let dialect = Dialect::of_central().await?;
    let started = Instant::now();
    let mut tally = Tally::default();
    let mut found: BTreeMap<String, Found> = BTreeMap::new();
    for step in 0..run.steps {
        let before = State::read().await?;
        let mut choices = run.step(test, step);
        let (me, op) = generate(&mut choices, &before, &dialect, mix);
        let result = op.execute(me, app).await;
        tally.add(&result);
        let after = State::read().await?;
        if let Err(leak) = verdict(me, &result, &before, &after) {
            let first = Found {
                step,
                me,
                op,
                leak,
                result: format!("{result:?}"),
            };
            let made = choices.made().to_vec();
            let smallest = shrink(app, &before, &dialect, mix, first, made).await?;
            found.entry(kind(&smallest.op)).or_insert(smallest);
        }
    }
    println!(
        "{test} on {:?}, {run}: {tally}, in {:.1?}",
        dialect.driver,
        started.elapsed()
    );

    let report: Vec<String> = found
        .values()
        .map(|found| {
            format!(
                "step {}, as {}: {}\n    {}\n    returned {}",
                found.step, found.me, found.op, found.leak, found.result
            )
        })
        .collect();
    assert!(
        report.is_empty(),
        "{run}: {} kinds of steps leaked on {:?}:\n{}",
        report.len(),
        dialect.driver,
        report.join("\n")
    );

    Ok(())
}

#[laravel::test(app = app)]
async fn random_work_stays_in_its_tenant(app: Application) -> laravel::Result<()> {
    random(&app, "random_work", Mix::Each).await
}

#[laravel::test(app = app)]
async fn random_raw_sql_stays_in_its_tenant(app: Application) -> laravel::Result<()> {
    random(&app, "random_raw_sql", Mix::Sql).await
}
