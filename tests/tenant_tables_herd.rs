//! 90 processes of a new release boot at the same moment, as the pods of a deploy do, and each
//! records the same new entries of the list of tenant tables. A binary of its own, so that no other
//! test holds connections of the server's 100 on PostgreSQL.

mod common;

use common::{Before, Deployment, table_migrations};
use laravel::db::{Driver, col};
use laravel::testing::prelude::*;
use redhaven_tenantry::{TenantryServiceProvider, by};
use tokio::task::JoinSet;

const PROCESSES: usize = 90;

/// The connections that the herd needs at once on MySQL and MariaDB.
const ROOM: i64 = 250;

/// Gives the server room for the 90 processes of the herd to connect at once. Each process opens
/// one connection to record. On PostgreSQL, the server's 100 hold them: the herd test runs alone.
/// On MySQL and MariaDB, the test raises `max_connections` to `ROOM` when it is lower. A connect
/// can open a second connection for a moment there, as MariaDB without TLS does, and the default
/// 151 is then too few. A process that can't connect at boot tries again a second later, and the
/// test counts that as a failed record.
async fn room_for_the_herd() -> laravel::Result<()> {
    let connection = laravel::db::default_connection()?;
    if !matches!(connection.driver(), Driver::MySql | Driver::MariaDb) {
        return Ok(());
    }
    let limit = connection.query("SELECT CAST(@@GLOBAL.max_connections AS SIGNED)");
    if limit.scalar::<i64>().await?.unwrap_or_default() < ROOM {
        let raise = connection.query("SET GLOBAL max_connections = 250");
        raise.statement().await?;
    }
    Ok(())
}

fn reads_the_list(sql: &str) -> bool {
    sql.starts_with("select") && sql.contains("from tenant_tables")
}

/// 2. Each of 90 processes that record the same new entries at once commits at boot: none
/// deadlocks, and each runs again at most once on the duplicate key. None refuses a write after
/// its boot, as a process does after another error, until a retry a second later commits.
#[laravel::test]
async fn ninety_processes_that_record_the_same_entries_at_once_all_commit() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_herd");
    let hand = deployment.configure().create();
    hand.scope(async || {
        deployment.reset().await?;
        room_for_the_herd().await
    })
    .await?;
    let migrator = deployment
        .configure()
        .with_migrations(table_migrations())
        .with_providers(|providers| {
            providers.add(TenantryServiceProvider::new().identify(by::domain()));
        })
        .create();
    migrator
        .scope(async || {
            migrator
                .command("migrate --force")
                .await
                .assert_successful();
        })
        .await;
    drop(migrator);

    let mut booted = JoinSet::new();
    let mut befores = Vec::new();
    for _ in 0..PROCESSES {
        let before = Before::watching();
        befores.push(before.clone());
        let provider = TenantryServiceProvider::new()
            .identify(by::domain())
            .tenant_table("notes")
            .tenant_table("newt")
            .tenant_table("counts");
        let process = deployment
            .configure()
            .with_config(|config, _| {
                let app = config.database.connections.get_mut("app").unwrap();
                app.max_connections = 1;
            })
            .with_providers(|providers| {
                providers.add(before);
                providers.add(provider);
            })
            .create();
        booted.spawn(async move { process.boot().await.map(|()| process) });
    }
    let mut processes = Vec::new();
    while let Some(process) = booted.join_next().await {
        processes.push(process.expect("a boot that ends")?);
    }
    let runs: Vec<usize> = befores
        .iter()
        .map(|before| before.tried(reads_the_list))
        .collect();

    assert!(runs.iter().all(|runs| (1..=2).contains(runs)), "{runs:?}");
    for process in &processes {
        let write = process.scope(async || {
            let none = laravel::db::table("tenant_tables").filter(col("id").lt(0));
            none.delete().await
        });
        write.await.map_err(|error| {
            let refused = format!("a process didn't commit its record at boot: {error:#}");
            laravel::Error::new(500, std::io::Error::other(refused))
        })?;
    }
    let entries = hand.scope(async || laravel::db::table("tenant_tables").count().await);
    assert_eq!(entries.await?, 3);
    drop(processes);
    Ok(())
}
