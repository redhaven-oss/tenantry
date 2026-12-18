use laravel::db::Transaction;
use redhaven_tenantry::TenantKey;

/// The oracle's tenant tables, with a check of each tenant key, and a join table as an app writes
/// one: two keys whose rows go with either row, and no tenant column.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("oracle_tickets", |table| {
            table.string("id").length(TenantKey::MAX_LENGTH).primary();
            table.string("tenant_id").index();
            table.string("subject");
            table.string("body");

            table.foreign(["tenant_id"]).references("tenants", ["id"]);
            table.check("oracle_tickets_tenant_key", TenantKey::check("id", "tenant_id"));
        })
        .await?;

    tx.schema()
        .create("oracle_replies", |table| {
            table.string("id").length(TenantKey::MAX_LENGTH).primary();
            table.string("tenant_id").index();
            table.string("ticket_id").length(TenantKey::MAX_LENGTH);
            table.string("body");

            table.foreign(["tenant_id"]).references("tenants", ["id"]);
            table.foreign(["ticket_id"]).references("oracle_tickets", ["id"]);
            table.check("oracle_replies_tenant_key", TenantKey::check("id", "tenant_id"));
            table.check("oracle_replies_ticket_tenant_key", TenantKey::check("ticket_id", "tenant_id"));
        })
        .await?;

    tx.schema()
        .create("oracle_labels", |table| {
            table.string("id").length(TenantKey::MAX_LENGTH).primary();
            table.string("tenant_id").index();
            table.string("name");

            table.foreign(["tenant_id"]).references("tenants", ["id"]);
            table.check("oracle_labels_tenant_key", TenantKey::check("id", "tenant_id"));
        })
        .await?;

    tx.schema()
        .create("oracle_label_ticket", |table| {
            table.string("label_id").length(TenantKey::MAX_LENGTH);
            table.string("ticket_id").length(TenantKey::MAX_LENGTH);

            table
                .foreign(["label_id"])
                .references("oracle_labels", ["id"])
                .cascade_on_delete();
            table
                .foreign(["ticket_id"])
                .references("oracle_tickets", ["id"])
                .cascade_on_delete();
            table.unique(["label_id", "ticket_id"]);
            table.check(
                "oracle_label_ticket_tenant_key",
                TenantKey::same_tenant("label_id", "ticket_id"),
            );
        })
        .await?;

    tx.schema()
        .create("oracle_notes", |table| {
            table.string("id").length(TenantKey::MAX_LENGTH).primary();
            table.string("tenant_id").index();
            table.string("notable_type");
            table.string("notable_id").length(TenantKey::MAX_LENGTH);
            table.string("body");

            table.foreign(["tenant_id"]).references("tenants", ["id"]);
            table.check("oracle_notes_tenant_key", TenantKey::check("id", "tenant_id"));
            table.check("oracle_notes_notable_tenant_key", TenantKey::check("notable_id", "tenant_id"));
        })
        .await
}
