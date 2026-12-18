//! What each tenant did, for its invoice. The events of every tenant share the tenant table
//! `usage_events` of the central database, which has no model.

use laravel::db::{self, col, values};
use laravel::time::Timestamp;
use serde::Serialize;

/// The usage of one kind, such as `task.created`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, db::FromRow)]
pub struct Usage {
    pub kind: String,
    pub count: i64,
}

/// Records that the current tenant did `kind`.
pub async fn record(kind: &str) -> laravel::Result<()> {
    // In `run`, the default connection is the tenant's database, so the query names the central
    // connection. The guard checks that the insert sets `tenant_id`.
    db::connection("central")?
        .table("usage_events")
        .insert(values! {
            tenant_id: redhaven_tenantry::id::<String>()?,
            kind: kind,
            created_at: laravel::now(),
        })
        .await?;

    Ok(())
}

/// The current tenant's usage since `since`, by kind.
pub async fn since(since: Timestamp) -> laravel::Result<Vec<Usage>> {
    // Without `scope`, the guard stops the query: it would read the rows of every tenant.
    db::connection("central")?
        .table("usage_events")
        .select(["kind"])
        .add_select([db::raw!("count(*)").alias("count")])
        .filter(redhaven_tenantry::scope(col("tenant_id")))
        .filter(col("created_at").ge(since))
        .group_by(["kind"])
        .order_by("kind")
        .get()
        .await
}

/// The month that an invoice bills now, such as `2026-12`, and its start.
pub fn this_month() -> laravel::Result<(String, Timestamp)> {
    let now = laravel::now();
    let start = now.first_of_month()?.start_of_day()?;

    Ok((now.strftime("%Y-%m").to_string(), start.timestamp()))
}
