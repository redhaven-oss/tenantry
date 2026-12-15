use laravel::db::Transaction;

// The staff of the company that runs the tracker. Each tenant has a `users` table of its own, in
// its database, and the same `User` model reads the one of the current connection.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("users", |table| {
            table.id();
            table.string("name");
            table.string("email").unique();
            table.string("password");
            table.remember_token();
            table.string("api_token").length(64).nullable().unique();
            table.timestamps();
        })
        .await
}
