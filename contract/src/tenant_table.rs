/// A table of a package that holds rows of tenants, and its tenant column.
///
/// The tenant column holds the [`Id`](crate::Id) of each row's tenant. A package submits each such
/// table with [`tenant_table!`](crate::tenant_table!), and the tenancy package reads them all with
/// [`tenant_tables`].
///
/// A tenancy package that deletes a tenant deletes the tenant's rows of each such table, before the
/// tenant's ID can be used again. Else a new tenant with the same ID reads the old tenant's rows.
pub struct TenantTable {
    table: &'static str,
    column: &'static str,
    locked_first: bool,
}

impl TenantTable {
    /// The table `table`, whose column `column` holds the tenant of each row.
    #[must_use]
    pub const fn new(table: &'static str, column: &'static str) -> Self {
        Self {
            table,
            column,
            locked_first: false,
        }
    }

    /// The same table, marked as locked first: some transactions of the package that submits the
    /// table lock one row of the tenant in this table before they write any other row of the
    /// tenant. A tenancy package that deletes a tenant deletes the tenant's rows of each marked
    /// table first, right after it takes the locks that [`hold`](crate::hold) conflicts with, and
    /// before it locks or deletes any other row of the tenant. So the delete waits for such a
    /// transaction and never holds a row that the transaction then waits for. The table keeps its
    /// mark when the application names it too.
    #[must_use]
    pub const fn locked_first(self) -> Self {
        Self {
            table: self.table,
            column: self.column,
            locked_first: true,
        }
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

    /// Whether [`locked_first`](Self::locked_first) marked the table.
    #[must_use]
    pub fn is_locked_first(&self) -> bool {
        self.locked_first
    }
}

inventory::collect!(TenantTable);

/// Each tenant table that a crate of this program submits, in no set order.
///
/// It holds them from before `main`, with no boot step. A crate is linked when the program uses it.
///
/// A tenancy package that deletes a tenant deletes that tenant's rows in each of these tables,
/// before the tenant's ID can be used again. Else a new tenant with the same ID reads the old
/// tenant's rows.
pub fn tenant_tables() -> impl Iterator<Item = &'static TenantTable> {
    inventory::iter::<TenantTable>.into_iter()
}

/// Submits a [`TenantTable`] at link time.
///
/// A package calls it once for each table, outside each function. Its argument is a constant.
///
/// ```
/// redhaven_tenant_contract::tenant_table!(redhaven_tenant_contract::TenantTable::new("orders", "tenant_id"));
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
