//! The open findings: forms of work that reach the rows of another tenant in this version of
//! Tenantry. The random work and the fixed cases leave out the forms of each finding in [`OPEN`].
//! A fix removes its entry, and the oracle checks its forms from then on.

/// A finding, by the forms of work that show it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finding {
    /// `attach`, `sync`, and `detach` with a key of another tenant, and raw SQL on the join table
    /// `oracle_label_ticket`.
    JoinTable,
    /// `update ignore` and `update low_priority` on MySQL and MariaDB, and `table oracle_tickets`
    /// on PostgreSQL and MySQL.
    UnparsedTable,
    /// A `/*M! .. */` comment on MariaDB.
    MariaDbComment,
    /// A `U&` name, `table_to_xml`, `query_to_xml`, and `do` on PostgreSQL, and a statement that
    /// `prepare` builds from text on MySQL and MariaDB.
    HiddenTable,
    /// A member that one tenant's `run` read, then saved, deleted, or followed in another
    /// tenant's `run`.
    ModelOfAnotherTenant,
}

/// The open findings, each with its cause.
const OPEN: &[(Finding, &str)] = &[
    (
        Finding::JoinTable,
        "a join table of two tenant models has no tenant column, so the guard lets each tenant \
         read and write each link",
    ),
    (
        Finding::UnparsedTable,
        "the guard passes a statement whose text names a tenant table and whose parse holds none",
    ),
    (
        Finding::MariaDbComment,
        "MariaDB runs the SQL of a `/*M! */` comment, and the guard reads it as a comment",
    ),
    (
        Finding::HiddenTable,
        "the guard checks a statement only when its text names a tenant table",
    ),
    (
        Finding::ModelOfAnotherTenant,
        "a model of a tenant's database keeps the connection that read it, so another tenant's \
         `run` writes in the first tenant's database",
    ),
];

impl Finding {
    /// Whether the finding is open, so that the oracle leaves its forms out.
    pub fn is_open(self) -> bool {
        OPEN.iter().any(|(open, _)| *open == self)
    }
}
