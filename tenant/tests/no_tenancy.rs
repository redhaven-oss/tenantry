//! A program that links no tenancy package, and no tenant table. This binary submits neither.

use redhaven_tenant::{tenancy, tenant_tables};

#[test]
fn a_program_without_a_tenancy_package_runs_no_tenants() {
    assert!(tenancy().is_none());
}

#[test]
fn a_program_without_tenant_tables_has_none() {
    assert_eq!(tenant_tables().count(), 0);
}
