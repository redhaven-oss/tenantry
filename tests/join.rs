mod common;

use std::future::IntoFuture;

use common::{assert_stopped, statements, tenant_id};
use laravel::db::{self, col, values};
use laravel::model::{BelongsToMany, create, model};
use laravel::testing::prelude::*;
use redhaven_tenantry::{
    Error, TenantKey, TenantModel, TenantTable, TenantryServiceProvider, by, central, run, tenants,
};

#[redhaven_tenantry::tenant_model]
#[model]
pub struct Label {
    pub id: TenantKey,
    pub tenant_id: String,
    pub name: String,
    #[belongs_to_many(filter = Ticket::scope())]
    pub tickets: BelongsToMany<Ticket>,
}

#[redhaven_tenantry::tenant_model]
#[model]
pub struct Ticket {
    pub id: TenantKey,
    pub tenant_id: String,
    pub name: String,
    #[belongs_to_many(filter = Label::scope())]
    pub labels: BelongsToMany<Label>,
}

laravel::db::migrations!(fn join_migrations = "tests/migrations/join");

/// An application with one database, in which `labels` and `tickets` are tables with tenant
/// keys, and `label_ticket` is their join table. The join table's foreign keys have no cascade.
/// The header `X-Tenant` names the tenant, so the application keeps its tenants.
fn app() -> Application {
    common::configure()
        .with_migrations(join_migrations())
        .with_providers(|providers| {
            let tenantry = TenantryServiceProvider::new()
                .tenant_model::<Label>()
                .tenant_model::<Ticket>()
                .tenant_table(TenantTable::join("label_ticket", ["label_id", "ticket_id"]))
                .identify(by::header("X-Tenant"));
            providers.add(tenantry);
        })
        .refresh_database()
        .seed(async || {
            tenants::create().id(tenant_id("acme")).await?;
            tenants::create().id(tenant_id("globex")).await?;
            Ok(())
        })
        .create()
}

/// A label and two tickets of the tenant `tenant`.
async fn fill(tenant: &str) -> laravel::Result<(Label, Ticket, Ticket)> {
    run(tenant_id(tenant), async || {
        let label = create!(Label { name: "urgent" }).await?;
        let first = create!(Ticket { name: "first" }).await?;
        let second = create!(Ticket { name: "second" }).await?;
        Ok((label, first, second))
    })
    .await
}

/// The links of the join table, each as its label's key and its ticket's key, read in `central`.
async fn links() -> laravel::Result<Vec<(String, String)>> {
    let ordered = || {
        db::table("label_ticket")
            .order_by(col("label_id"))
            .order_by(col("ticket_id"))
    };
    let labels: Vec<String> = central(|| ordered().pluck(col("label_id"))).await?;
    let tickets: Vec<String> = central(|| ordered().pluck(col("ticket_id"))).await?;
    Ok(labels.into_iter().zip(tickets).collect())
}

/// What stopped `work`: the name of the error, or of its condition, and its column.
async fn stopped<T>(work: impl IntoFuture<Output = laravel::Result<T>>) -> String {
    let Err(error) = work.await else {
        return "nothing".to_owned();
    };
    match error.downcast_ref::<Error>() {
        Some(Error::OtherTenant { column, .. }) => format!("OtherTenant {column}"),
        Some(Error::MovesRows { column, .. }) => format!("MovesRows {column}"),
        Some(Error::UnscopedInsert { column, .. }) => format!("UnscopedInsert {column}"),
        Some(Error::Unscoped {
            column, condition, ..
        }) => format!("{condition:?} {column}"),
        _ => error.to_string(),
    }
}

fn names(tickets: &[Ticket]) -> Vec<&str> {
    let mut names: Vec<&str> = tickets.iter().map(|ticket| ticket.name.as_str()).collect();
    names.sort_unstable();
    names
}

#[laravel::test(app = app)]
async fn a_belongs_to_many_reads_and_writes_the_links_of_its_tenant(
    _app: Application,
) -> laravel::Result<()> {
    let (label, first, second) = fill("acme").await?;

    run(tenant_id("acme"), async || {
        label.tickets().attach(first.id.clone()).await?;
        assert_eq!(
            db::table("label_ticket")
                .filter(col("label_id").eq(label.id.clone()))
                .count()
                .await?,
            1
        );
        assert_eq!(names(&label.tickets().get().await?), ["first"]);
        label
            .tickets()
            .sync(vec![first.id.clone(), second.id.clone()])
            .await?;
        assert_eq!(names(&label.tickets().get().await?), ["first", "second"]);
        assert_eq!(second.labels().get().await?.len(), 1);

        let loaded = Label::ours().with(Label::tickets).get().await?;
        assert_eq!(
            names(loaded[0].tickets.try_loaded().unwrap()),
            ["first", "second"]
        );
        let counted = Label::ours().with_count(Label::tickets).get().await?;
        assert_eq!(counted[0].tickets.count(), 2);
        assert_eq!(Label::ours().has(Label::tickets).count().await?, 1);
        let tickets = Ticket::ours().with(Ticket::labels).get().await?;
        assert!(
            tickets
                .iter()
                .all(|ticket| ticket.labels.try_loaded().unwrap().len() == 1)
        );

        label.tickets().detach(first.id.clone()).await?;
        label.tickets().toggle(vec![second.id.clone()]).await?;
        assert!(label.tickets().get().await?.is_empty());
        Ok(())
    })
    .await
}

#[laravel::test(app = app)]
async fn an_attach_of_a_model_of_another_tenant_fails_before_any_write(
    _app: Application,
) -> laravel::Result<()> {
    let (label, ..) = fill("acme").await?;
    let (_, globex, _) = fill("globex").await?;
    let statements = statements();

    run(tenant_id("acme"), async || {
        let attach = label.tickets().attach(globex.id.clone());
        assert_eq!(stopped(attach).await, "OtherTenant ticket_id");
        let sync = label.tickets().sync(vec![globex.id.clone()]);
        assert_eq!(stopped(sync).await, "OtherTenant ticket_id");
        let toggle = label.tickets().toggle(vec![globex.id.clone()]);
        assert_eq!(stopped(toggle).await, "OtherTenant ticket_id");
        Ok(())
    })
    .await?;

    let inserts: Vec<String> = statements
        .lock()
        .unwrap()
        .iter()
        .filter(|sql| sql.trim_start().to_ascii_lowercase().starts_with("insert"))
        .cloned()
        .collect();
    assert_eq!(inserts, Vec::<String>::new());
    assert_eq!(links().await?, []);
    Ok(())
}

#[laravel::test(app = app)]
async fn sql_on_the_join_table_needs_a_key_of_the_tenant(_app: Application) -> laravel::Result<()> {
    let (label, first, _) = fill("acme").await?;
    let (globex_label, globex, _) = fill("globex").await?;
    run(tenant_id("acme"), || {
        label.tickets().attach(first.id.clone())
    })
    .await?;
    run(tenant_id("globex"), || {
        globex_label.tickets().attach(globex.id.clone())
    })
    .await?;
    let table = || db::table("label_ticket");

    run(tenant_id("acme"), async || {
        let mine = || table().filter(col("label_id").eq(label.id.clone()));
        let stops = [
            (stopped(table().count()).await, "MissingKey label_id"),
            (
                stopped(table().filter(!col("ticket_id").like("acme.%")).delete()).await,
                "MissingKey label_id",
            ),
            (
                stopped(
                    table()
                        .filter(col("ticket_id").eq(globex.id.clone()))
                        .count(),
                )
                .await,
                "OtherTenant ticket_id",
            ),
            (
                stopped(
                    mine()
                        .filter(col("label_id").eq(globex_label.id.clone()))
                        .delete(),
                )
                .await,
                "OtherTenant label_id",
            ),
            (
                stopped(table().filter(col("label_id").eq(&label.id)).count()).await,
                "BoundKey label_id",
            ),
            (
                stopped(
                    table().insert(values! { label_id: &label.id, ticket_id: first.id.clone() }),
                )
                .await,
                "BoundKey label_id",
            ),
            (
                stopped(mine().update(values! { ticket_id: globex.id.clone() })).await,
                "MovesRows ticket_id",
            ),
            (
                stopped(table().insert(values! { label_id: label.id.clone() })).await,
                "UnscopedInsert ticket_id",
            ),
        ];
        for (stopped, expected) in stops {
            assert_eq!(stopped, expected);
        }
        Ok(())
    })
    .await?;
    assert_stopped!(Error::Outside { .. }, [table().count()]);
    assert_eq!(central(|| table().count()).await?, 2);
    Ok(())
}

#[laravel::test(app = app)]
async fn the_database_refuses_a_link_of_two_tenants(_app: Application) -> laravel::Result<()> {
    let (label, first, _) = fill("acme").await?;
    let (_, globex, _) = fill("globex").await?;
    let link = |ticket: &Ticket| {
        db::table("label_ticket").insert(values! {
            label_id: label.id.clone(),
            ticket_id: ticket.id.clone(),
        })
    };

    assert!(central(|| link(&globex)).await.is_err());
    central(|| link(&first)).await?;

    assert_eq!(
        links().await?,
        [(label.id.to_string(), first.id.to_string())]
    );
    Ok(())
}

#[laravel::test(app = app)]
async fn the_delete_of_a_tenant_deletes_its_links(_app: Application) -> laravel::Result<()> {
    let (label, first, second) = fill("acme").await?;
    let (globex_label, globex, _) = fill("globex").await?;
    run(tenant_id("acme"), || {
        label
            .tickets()
            .sync(vec![first.id.clone(), second.id.clone()])
    })
    .await?;
    run(tenant_id("globex"), || {
        globex_label.tickets().attach(globex.id.clone())
    })
    .await?;

    tenants::delete(tenant_id("acme")).await?;

    assert_eq!(
        links().await?,
        [(globex_label.id.to_string(), globex.id.to_string())]
    );
    Ok(())
}

#[test]
fn the_check_of_a_join_table_takes_names_without_quotes() {
    let names = [("label_id", "ticket_id"), ("_a", "b2")];
    for (key, other) in names {
        let _check = TenantKey::same_tenant(key, other);
    }
    for (key, other) in [
        ("label_id", "Ticket_id"),
        ("label id", "ticket_id"),
        ("", "b"),
    ] {
        let checked = std::panic::catch_unwind(|| TenantKey::same_tenant(key, other));
        assert!(checked.is_err(), "{key:?}, {other:?}");
    }
}
