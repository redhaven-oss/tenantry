use laravel::db::Connection;

pub async fn migrate(connection: &Connection) -> laravel::Result<()> {
    connection
        .schema()
        .create("tags", |table| {
            table.id();
            table.string("name");
        })
        .await
}
