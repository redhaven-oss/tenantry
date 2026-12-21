//! A program that links one tenancy package. This binary is that package: it submits a `Tenancy`
//! at link time, and no code of it runs before the tests. Its `Tenancy` has no `visits`, as each
//! `Tenancy` of 1.0.0 has none.

use std::sync::mpsc;

use redhaven_tenant_contract::__private::inventory;
use redhaven_tenant_contract::{
    Current, Id, Reach, Tenancy, Work, connection, current, enter, hold, list, run, tenancy,
};

/// Stands in for a `const fn` builder method of `Tenancy` in a later 1.x release.
const fn built(tenancy: Tenancy) -> Tenancy {
    tenancy
}

const TENANCY: Tenancy = built(Tenancy::new("test-tenancy"));

tenancy!(TENANCY);

#[test]
fn a_linked_tenancy_package_is_there_with_no_boot_step() {
    let tenancy = tenancy().expect("the tenancy that this binary submits");

    assert_eq!(tenancy.name(), "test-tenancy");
}

#[test]
fn the_tenancy_package_is_the_same_on_each_call() {
    let first = tenancy().expect("the tenancy that this binary submits");
    let second = tenancy().expect("the tenancy that this binary submits");

    assert!(std::ptr::eq(first, second));
}

/// The shape of `Tenancy` in a later 1.x release: private fields, an ability held as a function
/// pointer, set through a `const fn` method, and read back as `Option`. Each `submit!` below is the
/// body of `tenancy!`, with `Later` for `Tenancy`.
struct Later {
    name: &'static str,
    can_enter: Option<fn(&Id) -> bool>,
}

impl Later {
    const fn new(name: &'static str) -> Self {
        Self {
            name,
            can_enter: None,
        }
    }

    const fn with_can_enter(mut self, can_enter: fn(&Id) -> bool) -> Self {
        self.can_enter = Some(can_enter);
        self
    }

    fn can_enter(&self) -> Option<fn(&Id) -> bool> {
        self.can_enter
    }
}

inventory::collect!(Later);

fn only_acme(id: &Id) -> bool {
    id.as_str() == "acme"
}

const LATER: Later = Later::new("later").with_can_enter(only_acme);

const UNSET: Later = Later::new("unset");

inventory::submit! {
    {
        let later: Later = LATER;
        later
    }
}

inventory::submit! {
    {
        let later: Later = UNSET;
        later
    }
}

#[test]
fn a_later_tenancy_takes_a_function_pointer_in_a_constant_at_link_time() {
    let linked = |name| {
        inventory::iter::<Later>
            .into_iter()
            .find(|later| later.name == name)
            .expect("the submitted value")
    };

    let can_enter = linked("later").can_enter().expect("the ability is set");
    assert!(can_enter(&Id::from("acme")));
    assert!(!can_enter(&Id::from("globex")));
    assert!(linked("unset").can_enter().is_none());
}

/// What `run`, `hold` and `list` give when the `Tenancy` of the tenancy package has no `visits`.
const WITHOUT_VISITS: &str = "The tenancy package `test-tenancy` lets no background work reach \
                              its tenants: its `Tenancy` has no `visits`. Use a release of \
                              `test-tenancy` that calls `Tenancy::visits`.";

fn tenant(id: &str) -> Current {
    Current::Tenant(Id::from(id))
}

#[tokio::test]
async fn without_visits_run_runs_no_work_and_gives_an_error() {
    for state in [tenant("acme"), Current::Central] {
        let (sent, seen) = mpsc::channel();
        let work: Work = Box::pin(async move {
            sent.send(current()).expect("the test waits for the state");
        });

        let refused = run(state, work).await;

        assert_eq!(refused.unwrap_err().to_string(), WITHOUT_VISITS);
        assert!(seen.try_recv().is_err(), "the work didn't run");
    }
}

#[tokio::test]
async fn without_visits_hold_gives_an_error_in_a_tenant_and_outside() {
    for state in [tenant("acme"), Current::Outside] {
        let refused = enter(state, async { hold().await }).await;

        assert_eq!(refused.unwrap_err().to_string(), WITHOUT_VISITS);
    }
}

#[tokio::test]
async fn without_visits_hold_gives_yes_in_central_work() {
    let reach = enter(Current::Central, async { hold().await }).await;

    assert_eq!(reach.unwrap(), Reach::Yes);
}

#[tokio::test]
async fn without_visits_connection_is_none() {
    let in_acme = enter(tenant("acme"), async { connection() }).await;

    assert_eq!(in_acme, None);
}

#[tokio::test]
async fn without_visits_list_gives_an_error() {
    let refused = list(None, 10).await;

    assert_eq!(refused.unwrap_err().to_string(), WITHOUT_VISITS);
}
