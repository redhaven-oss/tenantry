//! The old name and the new one share one scope, and one set of tenant tables.

use redhaven_tenant::{Current, Id, TenantTable};

redhaven_tenant::tenant_table!(TenantTable::new("orders", "tenant_id"));

#[tokio::test]
async fn a_scope_entered_through_one_name_is_read_through_the_other() {
    let acme = Current::Tenant(Id::from("acme"));

    let read = redhaven_tenant_contract::enter(acme.clone(), async { redhaven_tenant::current() });
    assert_eq!(read.await, acme);
    let read = redhaven_tenant::enter(acme.clone(), async { redhaven_tenant_contract::current() });
    assert_eq!(read.await, acme);
}

#[test]
fn a_tenant_table_submitted_through_the_old_name_is_a_table_of_the_new_one() {
    let tables: Vec<&str> = redhaven_tenant_contract::tenant_tables()
        .map(TenantTable::table)
        .collect();
    assert_eq!(tables, ["orders"]);
}
