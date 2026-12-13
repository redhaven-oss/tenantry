use laravel::db::{Connection, Driver, values};

pub async fn migrate(connection: &Connection) -> laravel::Result<()> {
    let owners = connection.schema().create("owners", |table| {
        table.id();
    });
    owners.await?;
    let pets = connection.schema().create("pets", |table| {
        table.id();
        table.foreign_id("owner_id").constrained();
    });
    pets.await?;
    connection.table("owners").insert(values! { id: 1 }).await?;
    let pet = values! { owner_id: 1 };
    connection.table("pets").insert(pet).await?;

    let view = "CREATE VIEW pet_owners AS SELECT owner_id FROM pets";
    connection.query(view).statement().await?;
    if connection.driver() == Driver::Sqlite {
        let quoted = "CREATE TABLE \"a \"\"quoted\"\".name\" (id INTEGER)";
        connection.query(quoted).statement().await?;
    }
    Ok(())
}
