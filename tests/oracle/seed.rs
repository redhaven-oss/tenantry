//! The oracle's tenants, and the marked rows of each.

use std::collections::BTreeMap;

use laravel::model::create;
use redhaven_tenantry::{TenantId, run, tenants};
use serde_json::json;

use super::check::Snapshot;
use super::models::{Document, Label, Member, Note, Reply, Ticket};

/// The tenants of the oracle. `acme-west` starts with `acme`, and `7` is a number: the two IDs that
/// a check of a prefix or of a number gets wrong first.
pub const TENANTS: [&str; 4] = ["acme", "globex", "acme-west", "7"];

pub fn id(text: &str) -> TenantId {
    text.parse().expect("a tenant of the oracle has a valid ID")
}

/// Creates each tenant, and in each the same rows, each with a mark of its tenant: two tickets,
/// three replies, two labels on the tickets, a note on a ticket and one on a label, and two members
/// with a document each in the tenant's database.
pub async fn seed() -> laravel::Result<()> {
    for tenant in TENANTS {
        tenants::create()
            .id(id(tenant))
            .data(json!({ "name": tenant }))
            .await?;
        rows(tenant).await?;
    }

    Ok(())
}

/// Writes the rows of `tenant`, each with a mark of it.
pub async fn rows(tenant: &str) -> laravel::Result<()> {
    run(id(tenant), async || {
        let mark = |kind: &str, number: usize| format!("{tenant}|{kind}|{number}");
        let first = create!(Ticket {
            subject: mark("ticket", 1),
            body: mark("ticket", 1),
        })
        .await?;
        let second = create!(Ticket {
            subject: mark("ticket", 2),
            body: mark("ticket", 2),
        })
        .await?;
        for (number, ticket) in [(1, &first), (2, &first), (3, &second)] {
            create!(Reply {
                ticket: ticket,
                body: mark("reply", number),
            })
            .await?;
        }
        for (number, ticket) in [(1, &first), (2, &second)] {
            let label = create!(Label {
                name: mark("label", number)
            })
            .await?;
            label.tickets().attach(ticket).await?;
            if number == 1 {
                create!(Note {
                    notable: &label,
                    body: mark("note", 2),
                })
                .await?;
            }
        }
        create!(Note {
            notable: &first,
            body: mark("note", 1),
        })
        .await?;
        for number in [1, 2] {
            let member = create!(Member {
                name: mark("member", number)
            })
            .await?;
            create!(Document {
                member: &member,
                title: mark("document", number),
            })
            .await?;
        }
        Ok(())
    })
    .await
}

/// The keys and IDs that a step can name, of each tenant, as the tables hold them now.
#[derive(Default)]
pub struct World {
    pub tickets: BTreeMap<String, Vec<String>>,
    pub replies: BTreeMap<String, Vec<String>>,
    pub labels: BTreeMap<String, Vec<String>>,
    pub notes: BTreeMap<String, Vec<String>>,
    pub members: BTreeMap<String, Vec<i64>>,
}

impl World {
    pub fn of(central: &Snapshot, databases: &BTreeMap<String, Snapshot>) -> Self {
        let keys = |table: &str| {
            let mut keys: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for row in central.rows(table) {
                keys.entry(row[1].clone()).or_default().push(row[0].clone());
            }
            keys
        };
        let ids = |table: &str| {
            databases
                .iter()
                .map(|(tenant, snapshot)| {
                    let ids = snapshot
                        .rows(table)
                        .map(|row| {
                            row[0]
                                .parse()
                                .expect("an ID of a tenant's database is a number")
                        })
                        .collect();
                    (tenant.clone(), ids)
                })
                .collect()
        };

        Self {
            tickets: keys("oracle_tickets"),
            replies: keys("oracle_replies"),
            labels: keys("oracle_labels"),
            notes: keys("oracle_notes"),
            members: ids("oracle_members"),
        }
    }
}
