//! A program that links a tenancy package that lets background work reach its tenants. This binary
//! is that package: it submits a `Tenancy` with `visits`, and its four functions are fakes.

use std::sync::mpsc;

use redhaven_tenant_contract::{
    Current, Id, Listing, Reach, Reaching, Tenancy, Work, connection, current, enter, hold, list,
    run, tenancy,
};

/// The tenants of the fake package, in ascending order. `busy` is held for a moment, and `gone`
/// isn't there.
const TENANTS: [&str; 4] = ["acme", "busy", "globex", "initech"];

fn reach_of(state: &Current) -> Result<Reach, Box<dyn std::error::Error + Send + Sync>> {
    match state {
        Current::Tenant(id) if id.as_str() == "busy" => Ok(Reach::Later),
        Current::Tenant(id) if id.as_str() == "gone" => Ok(Reach::Gone),
        Current::Outside => Err("the fake package refuses work outside".into()),
        _ => Ok(Reach::Yes),
    }
}

fn fake_run(state: Current, work: Work) -> Reaching {
    Box::pin(async move {
        let reach = reach_of(&state)?;
        if reach == Reach::Yes {
            enter(state, work).await;
        }
        Ok(reach)
    })
}

/// Gives `Gone` in central work, where `hold` gives `Yes` without the package.
fn fake_hold() -> Reaching {
    let state = current();
    let reach = if state == Current::Central {
        Ok(Reach::Gone)
    } else {
        reach_of(&state)
    };
    Box::pin(async move { reach })
}

fn fake_connection() -> Option<String> {
    match current() {
        Current::Tenant(id) => Some(format!("tenant_{id}")),
        _ => None,
    }
}

fn fake_list(after: Option<Id>, limit: u32) -> Listing {
    Box::pin(async move {
        let ids = TENANTS
            .iter()
            .filter(|id| after.as_ref().is_none_or(|after| **id > after.as_str()))
            .take(usize::try_from(limit)?)
            .map(|id| Id::from(*id))
            .collect();
        Ok(ids)
    })
}

const TENANCY: Tenancy =
    Tenancy::new("test-tenancy").visits(fake_run, fake_hold, fake_connection, fake_list);

redhaven_tenant_contract::tenancy!(TENANCY);

fn tenant(id: &str) -> Current {
    Current::Tenant(Id::from(id))
}

/// Work that sends the state it runs in.
fn work_that_sends(sent: mpsc::Sender<Current>) -> Work {
    Box::pin(async move {
        sent.send(current()).expect("the test waits for the state");
    })
}

#[test]
fn a_package_with_visits_keeps_its_name() {
    let tenancy = tenancy().expect("the tenancy that this binary submits");

    assert_eq!(tenancy.name(), "test-tenancy");
}

#[tokio::test]
async fn run_runs_the_work_through_the_package() {
    for state in [tenant("acme"), Current::Central] {
        let (sent, seen) = mpsc::channel();

        let reach = run(state.clone(), work_that_sends(sent)).await;

        assert_eq!(reach.unwrap(), Reach::Yes);
        assert_eq!(
            seen.try_recv(),
            Ok(state),
            "the work runs in the scope it names"
        );
    }
}

#[tokio::test]
async fn run_gives_what_the_package_gives() {
    for (id, expected) in [("busy", Reach::Later), ("gone", Reach::Gone)] {
        let (sent, seen) = mpsc::channel();

        let reach = run(tenant(id), work_that_sends(sent)).await;

        assert_eq!(reach.unwrap(), expected);
        assert!(
            seen.try_recv().is_err(),
            "the package ran no work for `{id}`"
        );
    }
    let (sent, _) = mpsc::channel();
    let refused = run(Current::Outside, work_that_sends(sent)).await;

    assert_eq!(
        refused.unwrap_err().to_string(),
        "the fake package refuses work outside",
    );
}

#[tokio::test]
async fn hold_gives_what_the_package_gives_in_the_scope() {
    for (state, expected) in [
        (tenant("acme"), Reach::Yes),
        (tenant("busy"), Reach::Later),
        (tenant("gone"), Reach::Gone),
    ] {
        let reach = enter(state, async { hold().await }).await;

        assert_eq!(reach.unwrap(), expected);
    }
    let refused = enter(Current::Outside, async { hold().await }).await;

    assert_eq!(
        refused.unwrap_err().to_string(),
        "the fake package refuses work outside",
    );
}

#[tokio::test]
async fn hold_gives_yes_in_central_work_without_the_package() {
    let reach = enter(Current::Central, async { hold().await }).await;

    assert_eq!(
        reach.unwrap(),
        Reach::Yes,
        "the package's `hold` gives `Gone` there"
    );
}

#[tokio::test]
async fn connection_is_what_the_package_names_in_the_scope() {
    let in_acme = enter(tenant("acme"), async { connection() }).await;
    let in_central = enter(Current::Central, async { connection() }).await;

    assert_eq!(in_acme.as_deref(), Some("tenant_acme"));
    assert_eq!(in_central, None);
}

#[tokio::test]
async fn list_pages_through_the_ids_of_the_package() {
    let pages = [
        (None, 2, &["acme", "busy"][..]),
        (Some("busy"), 1, &["globex"][..]),
        (Some("busy"), 10, &["globex", "initech"][..]),
        (Some("initech"), 10, &[][..]),
    ];
    for (after, limit, expected) in pages {
        let ids = list(after.map(Id::from), limit).await.unwrap();

        let ids: Vec<&str> = ids.iter().map(Id::as_str).collect();
        assert_eq!(ids, expected, "{limit} IDs after {after:?}");
    }
}

#[test]
fn reach_has_three_variants_that_copy_and_compare() {
    let variants = [Reach::Yes, Reach::Later, Reach::Gone];
    let copied = variants;

    assert_eq!(variants, copied);
    assert_ne!(Reach::Yes, Reach::Later);
    assert_ne!(Reach::Later, Reach::Gone);
    assert_eq!(format!("{variants:?}"), "[Yes, Later, Gone]");
}
