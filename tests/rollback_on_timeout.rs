//! The hold reads `innodb_rollback_on_timeout` once in a process, on MySQL and MariaDB. Its test
//! is the first hold of its process, so it alone sees that read: a binary of its own holds it.

mod common;

use common::{Deployment, tenant_id};
use laravel::db;
use redhaven_tenantry::{TenantryServiceProvider, by, run, tenants};

/// The first hold of a process on MySQL and MariaDB reads whether the server has
/// `innodb_rollback_on_timeout` ON, and gives the error of that read. CI's servers have the
/// setting OFF, so this test shows that the hold reads it at all.
#[laravel::test]
async fn the_first_hold_of_a_process_reads_whether_the_server_rolls_back_on_a_lock_error()
-> laravel::Result<()> {
    let deployment = Deployment::new("rollback_setting");
    let app = deployment
        .configure()
        .with_providers(|providers| {
            providers.add(TenantryServiceProvider::new().identify(by::domain()));
        })
        .create();
    let test = async |_| {
        let Some(server) = deployment.server.as_deref() else {
            return Ok(());
        };
        if server.starts_with("postgres") {
            return Ok(());
        }
        tenants::create().id(tenant_id("acme")).await?;
        db::manager().before_executing(|query| {
            if query.sql.contains("innodb_rollback_on_timeout") {
                return Err(laravel::Error::msg("the server's variables are away"));
            }
            Ok(())
        });

        let held = run(tenant_id("acme"), || {
            db::transaction(async |_| {
                Ok(redhaven_tenant_contract::hold()
                    .await
                    .map_err(|e| e.to_string()))
            })
        });

        let error = held.await?.unwrap_err();
        assert!(error.contains("the server's variables are away"), "{error}");
        Ok(())
    };

    deployment.run(app, test).await
}
