use std::sync::atomic::Ordering;

use laravel::db::{Connection, values};

pub async fn migrate(connection: &Connection) -> laravel::Result<()> {
    if crate::THE_TAG_FAILS.load(Ordering::Relaxed) {
        return Err(laravel::Error::msg("the first tag fails"));
    }
    connection
        .table("tags")
        .insert(values! { name: "first" })
        .await?;
    Ok(())
}
