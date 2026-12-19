//! A program that links two tenancy packages, which is a mistake. This binary submits two.

use redhaven_tenant::{Tenancy, tenancy};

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
