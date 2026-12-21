//! A program that links two tenancy packages, which is a mistake. This binary submits two.

use redhaven_tenant_contract::{Current, Tenancy, connection, hold, list, run, tenancy};

tenancy!(Tenancy::new("alpha"));
tenancy!(Tenancy::new("omega"));

const MESSAGE: &str = "2 tenancy packages are linked: `alpha`, `omega`. A program has one. \
                       Remove the others from its `Cargo.toml`.";

#[test]
#[should_panic(
    expected = "2 tenancy packages are linked: `alpha`, `omega`. A program has one. Remove the others from its `Cargo.toml`."
)]
fn two_tenancy_packages_panic_and_name_both() {
    let _ = tenancy();
}

#[test]
fn each_call_panics_with_the_same_message() {
    for _ in 0..3 {
        let Err(panic) = std::panic::catch_unwind(tenancy) else {
            panic!("two tenancy packages don't panic");
        };
        let message = panic.downcast_ref::<String>().expect("a formatted message");

        assert_eq!(message, MESSAGE);
    }
}

#[test]
fn each_function_that_reaches_the_tenancy_package_panics_with_the_same_message() {
    let calls: [(&str, fn()); 4] = [
        ("run", || drop(run(Current::Central, Box::pin(async {})))),
        ("hold", || drop(hold())),
        ("connection", || drop(connection())),
        ("list", || drop(list(None, 10))),
    ];
    for (name, call) in calls {
        let Err(panic) = std::panic::catch_unwind(call) else {
            panic!("`{name}` doesn't panic with two tenancy packages");
        };
        let message = panic.downcast_ref::<String>().expect("a formatted message");

        assert_eq!(message, MESSAGE, "the panic of `{name}`");
    }
}
