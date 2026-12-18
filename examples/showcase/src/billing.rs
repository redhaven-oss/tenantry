//! The invoices of the company that runs the tracker to its tenants.

use laravel::model::create;
use laravel::prelude::*;
use redhaven_tenantry::{Tenant, TenantModel, run};
use serde::{Deserialize, Serialize};

use crate::models::{Invoice, InvoiceLine};
use crate::usage;

/// A tenant's plan, in its `data`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Enum)]
#[serde(rename_all = "snake_case")]
pub enum Plan {
    Free,
    Pro,
}

impl Plan {
    fn price_cents(self) -> i64 {
        match self {
            Self::Free => 0,
            Self::Pro => 4900,
        }
    }
}

/// The price of each task that a tenant creates.
const TASK_CENTS: i64 = 5;

/// Issues this month's invoice of `tenant`, or returns `None` when it exists.
pub async fn issue(tenant: &Tenant) -> laravel::Result<Option<Invoice>> {
    let plan = tenant.get::<Plan>("plan").unwrap_or(Plan::Free);
    let (period, month_start) = usage::this_month()?;

    // A create of a tenant model sets its tenant and its key, so it runs as the tenant. In
    // `central`, it fails with `Error::NoTenant`.
    run(&tenant.id, async || {
        if Invoice::ours().filter(Invoice::period.eq(&period)).exists().await? {
            return Ok(None);
        }

        let usage = usage::since(month_start).await?;
        let tasks = usage
            .iter()
            .find(|usage| usage.kind == "task.created")
            .map_or(0, |usage| usage.count);
        let lines = [
            (format!("The {plan:?} plan"), 1, plan.price_cents()),
            ("Tasks created".to_owned(), tasks, tasks * TASK_CENTS),
        ];

        let invoice = create!(Invoice {
            period: &period,
            total_cents: lines.iter().map(|(_, _, cents)| cents).sum::<i64>(),
        })
        .await?;
        for (description, quantity, amount_cents) in lines {
            create!(InvoiceLine {
                invoice: &invoice,
                description,
                quantity,
                amount_cents,
            })
            .await?;
        }

        Ok(Some(invoice))
    })
    .await
}
