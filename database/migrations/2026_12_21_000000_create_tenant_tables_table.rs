use laravel::db::{Driver, Transaction};

pub(crate) async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    let each_statement_commits = matches!(tx.driver(), Driver::MySql | Driver::MariaDb);
    let created = if each_statement_commits {
        "tenant_tables_without_a_name"
    } else {
        "tenant_tables"
    };
    if each_statement_commits {
        tx.schema().drop_if_exists(created).await?;
    }
    tx.schema()
        .create(created, |table| {
            table.id();
            table.string("connection_name").length(64).default("");
            table.string("table_name");
            table.string("column_name").length(64);
            table.boolean("prefix").default(false);
            table.boolean("locked_first").default(false);

            table
                .unique([
                    "connection_name",
                    "table_name",
                    "column_name",
                    "prefix",
                    "locked_first",
                ])
                .name("tenant_tables_entry_unique");
            table.charset("utf8mb4");
            table.collation("utf8mb4_bin");
        })
        .await?;
    if each_statement_commits {
        tx.schema().rename(created, "tenant_tables").await?;
    }

    Ok(())
}
