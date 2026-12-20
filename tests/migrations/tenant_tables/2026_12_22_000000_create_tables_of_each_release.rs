use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    for name in ["notes", "newt"] {
        tx.schema()
            .create(name, |table| {
                table.id();
                table.string("tenant_id").index();
                table.string("body");
            })
            .await?;
    }

    tx.schema()
        .create("counts", |table| {
            table.id();
            table.integer("tenant_id").index();
            table.string("body");
        })
        .await?;

    tx.schema()
        .create("label_note", |table| {
            table.string("label_id");
            table.string("note_id");
        })
        .await?;

    tx.schema()
        .create("parents", |table| {
            table.id();
            table.string("tenant_id").index();
        })
        .await?;

    tx.schema()
        .create("children", |table| {
            table.id();
            table.string("tenant_id").index();
            table.foreign_id("parent_id").constrained();
        })
        .await?;

    tx.schema()
        .create("grandchildren", |table| {
            table.id();
            table.string("tenant_id").index();
            table.foreign_id("child_id").references("children");
        })
        .await?;

    tx.schema()
        .create("hens", |table| {
            table.id();
            table.string("tenant_id").index();
            table.big_integer("egg_id").unsigned().nullable();
        })
        .await?;

    tx.schema()
        .create("eggs", |table| {
            table.id();
            table.string("tenant_id").index();
            table.foreign_id("hen_id").constrained();
        })
        .await?;

    tx.schema()
        .alter("hens", |table| {
            table.foreign(["egg_id"]).references("eggs", ["id"]);
        })
        .await?;

    tx.schema()
        .create("owned", |table| {
            table.id();
            table.string("tenant_id").index();

            table.foreign(["tenant_id"]).references("tenants", ["id"]);
        })
        .await
}
