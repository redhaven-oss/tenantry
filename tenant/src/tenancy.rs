/// What a tenancy package says about itself.
///
/// Its fields are private, so a 1.x release can add to it. A tenancy package submits one with
/// [`tenancy!`](crate::tenancy!).
///
/// A tenancy package has two duties beside its scopes. Each tenant's ID is text of 1 to 63
/// characters, never empty. When it deletes a tenant, it deletes that tenant's rows in each table
/// of [`tenant_tables`](crate::tenant_tables), before the ID can be used again. Else a new tenant
/// with the same ID reads the old tenant's rows.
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
/// submits a [`Tenancy`]. A crate is linked when the program uses it. So it is `Some` only in a
/// program that uses the tenancy package. A package checks its rules for tenants in a test only
/// when that test's program uses the tenancy package too.
///
/// It allocates nothing, so a package can call it on each request.
///
/// # Panics
///
/// When two tenancy packages are linked. A program has one. The message names each, in order.
#[must_use]
pub fn tenancy() -> Option<&'static Tenancy> {
    let mut linked = inventory::iter::<Tenancy>.into_iter();
    let first = linked.next();
    if linked.next().is_some() {
        two_tenancies();
    }
    first
}

#[expect(
    clippy::panic,
    reason = "the scope of one tenancy package would hold the tenants of the other"
)]
fn two_tenancies() -> ! {
    let mut names: Vec<&str> = inventory::iter::<Tenancy>
        .into_iter()
        .map(|tenancy| tenancy.name)
        .collect();
    names.sort_unstable();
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
