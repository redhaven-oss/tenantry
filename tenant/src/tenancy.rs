/// What a tenancy package says about itself.
///
/// Its fields are private, so a 1.x release can add to it. A tenancy package submits one with
/// [`tenancy!`](crate::tenancy!).
pub struct Tenancy {
    name: &'static str,
}

impl Tenancy {
    /// A tenancy package named `name`, such as the name of its crate.
    #[must_use]
    pub const fn new(name: &'static str) -> Self {
        Self { name }
    }

    /// The name of the tenancy package.
    #[must_use]
    pub fn name(&self) -> &'static str {
        self.name
    }
}

inventory::collect!(Tenancy);

/// The tenancy package of this program, if one is linked. `None` means the program runs no tenants.
///
/// It is `Some` from before `main`, with no boot step, in each program that links a crate that
/// submits a [`Tenancy`]. A crate is linked when the program uses it.
///
/// # Panics
///
/// When two tenancy packages are linked. A program has one. The message names each, in order.
#[must_use]
pub fn tenancy() -> Option<&'static Tenancy> {
    let mut linked: Vec<&'static Tenancy> = inventory::iter::<Tenancy>.into_iter().collect();
    if linked.len() > 1 {
        two_tenancies(&mut linked);
    }
    linked.pop()
}

#[expect(
    clippy::panic,
    reason = "the scope of one tenancy package would hold the tenants of the other"
)]
fn two_tenancies(linked: &mut [&'static Tenancy]) -> ! {
    linked.sort_by_key(|tenancy| tenancy.name);
    let names: Vec<&str> = linked.iter().map(|tenancy| tenancy.name).collect();
    panic!(
        "{} tenancy packages are linked: `{}`. A program has one. Remove the others from its \
         `Cargo.toml`.",
        names.len(),
        names.join("`, `"),
    );
}

/// Submits a [`Tenancy`] at link time.
///
/// Only a tenancy package calls it, once, outside each function. Its argument is a constant.
///
/// ```
/// redhaven_tenant::tenancy!(redhaven_tenant::Tenancy::new("my-tenancy"));
/// ```
#[macro_export]
macro_rules! tenancy {
    ($tenancy:expr) => {
        $crate::__private::inventory::submit! {
            {
                let tenancy: $crate::Tenancy = $tenancy;
                tenancy
            }
        }
    };
}
