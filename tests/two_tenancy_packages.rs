//! A program that links a second tenancy package beside Tenantry, which is a mistake. This binary
//! submits the second one, so each of its tests runs in such a program.

mod common;

use laravel::testing::prelude::*;
use redhaven_tenantry::TenantryServiceProvider;

redhaven_tenant_contract::tenancy!(redhaven_tenant_contract::Tenancy::new("another-tenancy"));

#[test]
#[should_panic(
    expected = "2 tenancy packages are linked: `another-tenancy`, `redhaven-tenantry`. A program has one. Remove the others from its `Cargo.toml`."
)]
fn the_application_stops_at_boot() {
    let _application: Application = common::configure()
        .with_providers(|providers| {
            providers.add(TenantryServiceProvider::new());
        })
        .create();
}

#[test]
fn without_the_provider_the_application_boots() {
    let _application: Application = common::configure().create();
}
