use std::sync::atomic::Ordering;

use laravel::db::{self, Transaction};

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    let body = "first";
    db::query!(tx, "INSERT INTO entries (body) VALUES ({body})")
        .insert()
        .await?;
    if crate::THE_ENTRY_FAILS.load(Ordering::Relaxed) {
        return Err(laravel::Error::msg("the first entry fails"));
    }
    Ok(())
}
