//! A program that links no tenancy package, and no tenant table. This binary submits neither.

use std::sync::mpsc;

use redhaven_tenant_contract::{
    Current, Id, Reach, connection, current, enter, hold, list, run, tenancy, tenant_tables,
};

fn tenant(id: &str) -> Current {
    Current::Tenant(Id::from(id))
}

#[test]
fn a_program_without_a_tenancy_package_runs_no_tenants() {
    assert!(tenancy().is_none());
}

#[test]
fn a_program_without_tenant_tables_has_none() {
    assert_eq!(tenant_tables().count(), 0);
}

#[tokio::test]
async fn with_no_package_run_enters_the_scope_and_runs_the_work() {
    for state in [tenant("acme"), Current::Central, Current::Outside] {
        let (sent, seen) = mpsc::channel();

        let reach = run(
            state.clone(),
            Box::pin(async move {
                sent.send(current()).expect("the test waits for the state");
            }),
        )
        .await;

        assert_eq!(reach.unwrap(), Reach::Yes);
        assert_eq!(
            seen.try_recv(),
            Ok(state),
            "the work runs in the scope it names"
        );
    }
}

#[tokio::test]
async fn with_no_package_hold_gives_yes() {
    for state in [tenant("acme"), Current::Central, Current::Outside] {
        let reach = enter(state, async { hold().await }).await;

        assert_eq!(reach.unwrap(), Reach::Yes);
    }
}

#[tokio::test]
async fn with_no_package_connection_is_none() {
    let in_acme = enter(tenant("acme"), async { connection() }).await;

    assert_eq!(in_acme, None);
}

#[tokio::test]
async fn with_no_package_list_is_empty() {
    assert_eq!(list(None, 10).await.unwrap(), []);
    assert_eq!(list(Some(Id::from("acme")), 10).await.unwrap(), []);
}
