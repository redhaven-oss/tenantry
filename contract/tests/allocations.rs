//! What `tenancy()` allocates. A package with tenant data calls it on each request. This binary
//! submits one tenancy package, and counts the allocations of the thread with `allocation-counter`,
//! whose allocator holds the `unsafe` that this crate forbids.

use std::hint::black_box;

use redhaven_tenant_contract::{Tenancy, tenancy};

tenancy!(Tenancy::new("test-tenancy"));

#[test]
fn tenancy_allocates_nothing() {
    let allocated = allocation_counter::measure(|| {
        for _ in 0..100 {
            black_box(tenancy());
        }
    });

    assert_eq!(
        allocated.count_total, 0,
        "\n100 calls of `tenancy()` allocated {} times. A package calls it on each request. Look at \
         the first two submitted values alone, and build the list of names only on the path that \
         panics.\n",
        allocated.count_total,
    );
}
