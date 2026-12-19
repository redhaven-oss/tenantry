/// A table of a package that holds rows of tenants, and its tenant column.
///
/// The tenant column holds the [`Id`](crate::Id) of each row's tenant. A package submits each such
/// table with [`tenant_table!`](crate::tenant_table!), and the tenancy package reads them all with
/// [`tenant_tables`].
pub struct TenantTable {
    table: &'static str,
    column: &'static str,
}

impl TenantTable {
    /// The table `table`, whose column `column` holds the tenant of each row.
    #[must_use]
    pub const fn new(table: &'static str, column: &'static str) -> Self {
        Self { table, column }
    }

    /// The name of the table.
    #[must_use]
    pub fn table(&self) -> &'static str {
        self.table
    }

    /// The name of the tenant column.
    #[must_use]
    pub fn column(&self) -> &'static str {
        self.column
    }
}

inventory::collect!(TenantTable);

/// Each tenant table that a crate of this program submits, in no set order.
///
/// It holds them from before `main`, with no boot step. A crate is linked when the program uses it.
pub fn tenant_tables() -> impl Iterator<Item = &'static TenantTable> {
    inventory::iter::<TenantTable>.into_iter()
}

/// Submits a [`TenantTable`] at link time.
///
/// A package calls it once for each table, outside each function. Its argument is a constant.
///
/// ```
/// redhaven_tenant::tenant_table!(redhaven_tenant::TenantTable::new("orders", "tenant_id"));
/// ```
#[macro_export]
macro_rules! tenant_table {
    ($table:expr) => {
        $crate::__private::inventory::submit! {
            {
                let table: $crate::TenantTable = $table;
                table
            }
        }
    };
}
