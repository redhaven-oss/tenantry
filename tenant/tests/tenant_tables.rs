//! A program whose crates submit tenant tables. This binary submits two, and no tenancy package.

use redhaven_tenant::{TenantTable, tenancy, tenant_table, tenant_tables};

tenant_table!(TenantTable::new("events", "tenant_id"));

const SNAPSHOTS: TenantTable = TenantTable::new("snapshots", "owner");

tenant_table!(SNAPSHOTS);

#[test]
fn each_submitted_table_is_there_with_its_column() {
    let mut tables: Vec<_> = tenant_tables()
        .map(|table| (table.table(), table.column()))
        .collect();
    tables.sort_unstable();

    assert_eq!(tables, [("events", "tenant_id"), ("snapshots", "owner")]);
}

#[test]
fn tables_alone_are_not_a_tenancy_package() {
    assert!(tenancy().is_none());
}
