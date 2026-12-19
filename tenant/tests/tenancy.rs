//! A program that links one tenancy package. This binary is that package: it submits a `Tenancy`
//! at link time, and no code of it runs before the tests.

use redhaven_tenant::__private::inventory;
use redhaven_tenant::{Id, Tenancy, tenancy};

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
