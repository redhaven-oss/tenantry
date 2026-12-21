//! The scope: where the running work is.

use std::sync::Arc;

use redhaven_tenant_contract::{Current, Id, current, enter};
use tokio::sync::Barrier;

fn tenant(id: &str) -> Current {
    Current::Tenant(Id::from(id))
}

#[test]
fn outside_each_scope_the_work_is_outside() {
    assert_eq!(current(), Current::Outside);
}

#[tokio::test]
async fn on_the_runtime_outside_each_scope_the_work_is_outside() {
    assert_eq!(current(), Current::Outside);
}

#[tokio::test]
async fn the_work_sees_the_state_it_runs_in() {
    enter(tenant("acme"), async {
        assert_eq!(current(), tenant("acme"));
    })
    .await;
    enter(Current::Central, async {
        assert_eq!(current(), Current::Central);
    })
    .await;

    assert_eq!(current(), Current::Outside, "a scope ends with its work");
}

#[tokio::test]
async fn enter_returns_what_the_work_returns() {
    let returned = enter(tenant("acme"), async { 7 }).await;

    assert_eq!(returned, 7);
}

#[tokio::test]
async fn the_inner_scope_wins_until_it_ends() {
    enter(tenant("acme"), async {
        enter(tenant("globex"), async {
            assert_eq!(current(), tenant("globex"));
            enter(Current::Central, async {
                assert_eq!(current(), Current::Central);
            })
            .await;
            assert_eq!(current(), tenant("globex"));
        })
        .await;
        assert_eq!(current(), tenant("acme"));
    })
    .await;
}

#[tokio::test]
async fn entering_outside_leaves_the_scope() {
    enter(tenant("acme"), async {
        enter(Current::Outside, async {
            assert_eq!(current(), Current::Outside);
        })
        .await;
        assert_eq!(current(), tenant("acme"));
    })
    .await;
}

#[tokio::test]
async fn a_spawned_task_starts_outside() {
    let seen = enter(tenant("acme"), async {
        tokio::spawn(async { current() }).await
    })
    .await;

    assert_eq!(seen.unwrap(), Current::Outside);
}

#[tokio::test]
async fn a_spawned_task_that_enters_the_state_sees_it() {
    let seen = enter(tenant("acme"), async {
        let state = current();
        tokio::spawn(enter(state, async { current() })).await
    })
    .await;

    assert_eq!(seen.unwrap(), tenant("acme"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tasks_at_the_same_moment_each_see_their_own_scope() {
    const TASKS: usize = 16;
    let barrier = Arc::new(Barrier::new(TASKS));
    let tasks: Vec<_> = (0..TASKS)
        .map(|task| {
            let barrier = Arc::clone(&barrier);
            let state = match task % 3 {
                0 => Current::Central,
                1 => Current::Outside,
                _ => tenant(&format!("tenant-{task}")),
            };
            tokio::spawn(enter(state.clone(), async move {
                for _ in 0..50 {
                    assert_eq!(current(), state);
                    barrier.wait().await;
                    tokio::task::yield_now().await;
                }
                current() == state
            }))
        })
        .collect();

    for task in tasks {
        assert!(task.await.unwrap(), "a task saw the scope of another");
    }
}

#[test]
fn an_id_is_its_text() {
    let id = Id::from("acme");

    assert_eq!(id.as_str(), "acme");
    assert_eq!(id.as_ref(), "acme");
    assert_eq!(id.to_string(), "acme");
    assert_eq!(format!("{id:?}"), r#"Id("acme")"#);
}

#[test]
fn ids_of_the_same_text_are_equal() {
    let text: Arc<str> = Arc::from("acme");

    assert_eq!(Id::from(text), Id::from("acme"));
    assert_ne!(Id::from("acme"), Id::from("globex"));
    let ids: std::collections::HashSet<Id> = [Id::from("acme"), Id::from("acme")].into();
    assert_eq!(ids.len(), 1);
}
