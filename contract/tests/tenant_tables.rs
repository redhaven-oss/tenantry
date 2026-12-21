//! A program whose crates submit tenant tables. This binary submits three, one of them marked as
//! locked first, and no tenancy package.

use redhaven_tenant_contract::{TenantTable, tenancy, tenant_table, tenant_tables};

tenant_table!(TenantTable::new("events", "tenant_id"));

const SNAPSHOTS: TenantTable = TenantTable::new("snapshots", "owner");

tenant_table!(SNAPSHOTS);

static ORDERS: TenantTable = TenantTable::new("orders", "tenant_id").locked_first();

tenant_table!(TenantTable::new("orders", "tenant_id").locked_first());

#[test]
fn each_submitted_table_is_there_with_its_column() {
    let mut tables: Vec<_> = tenant_tables()
        .map(|table| (table.table(), table.column()))
        .collect();
    tables.sort_unstable();

    assert_eq!(
        tables,
        [
            ("events", "tenant_id"),
            ("orders", "tenant_id"),
            ("snapshots", "owner")
        ]
    );
}

#[test]
fn each_submitted_table_keeps_its_mark() {
    let mut marks: Vec<_> = tenant_tables()
        .map(|table| (table.table(), table.is_locked_first()))
        .collect();
    marks.sort_unstable();

    assert_eq!(
        marks,
        [("events", false), ("orders", true), ("snapshots", false)]
    );
}

#[test]
fn a_new_table_is_not_locked_first() {
    assert!(!SNAPSHOTS.is_locked_first());
}

#[test]
fn locked_first_keeps_the_table_and_its_column() {
    assert_eq!(ORDERS.table(), "orders");
    assert_eq!(ORDERS.column(), "tenant_id");
    assert!(ORDERS.is_locked_first());
}

#[test]
fn tables_alone_are_not_a_tenancy_package() {
    assert!(tenancy().is_none());
}
