//! 90 processes of a new release boot at the same moment, as the pods of a deploy do, and each
//! records the same new entries of the list of tenant tables. A binary of its own, so that no other
//! test holds connections of the server's 100 on PostgreSQL.

mod common;

use std::time::Duration;

use common::{Before, Deployment, table_migrations};
use laravel::testing::prelude::*;
use redhaven_tenantry::{TenantryServiceProvider, by};
use tokio::task::JoinSet;

const PROCESSES: usize = 90;

fn reads_the_list(sql: &str) -> bool {
    sql.starts_with("select") && sql.contains("from tenant_tables")
}

/// 2. Each of 90 processes that record the same new entries at once commits at boot: none
/// deadlocks, and each runs again at most once on the duplicate key. None tries again a second
/// later, as a process does after another error.
#[laravel::test]
async fn ninety_processes_that_record_the_same_entries_at_once_all_commit() -> laravel::Result<()> {
    let deployment = Deployment::new("tables_herd");
    let hand = deployment.configure().create();
    hand.scope(async || deployment.reset().await).await?;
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
    tokio::time::sleep(Duration::from_millis(1500)).await;

    let runs: Vec<usize> = befores
        .iter()
        .map(|before| before.tried(reads_the_list))
        .collect();
    assert!(runs.iter().all(|runs| (1..=2).contains(runs)), "{runs:?}");
    let entries = hand.scope(async || laravel::db::table("tenant_tables").count().await);
    assert_eq!(entries.await?, 3);
    drop(processes);
    Ok(())
}
