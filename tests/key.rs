mod common;

use common::{assert_stopped, statements, tenant_id};
use laravel::db::{self, col, values};
use laravel::model::{BelongsTo, HasMany, create, model, row, update};
use laravel::testing::prelude::*;
use laravel::url::RouteParam;
use redhaven_tenantry::{
    Error, Ours, TenantCondition, TenantKey, TenantModel, TenantryServiceProvider, by, central,
    run, tenants,
};
use serde::Deserialize;

#[redhaven_tenantry::tenant_model]
#[model]
#[derive(Deserialize)]
pub struct Board {
    pub id: TenantKey,
    pub tenant_id: String,
    pub name: String,
    #[has_many(filter = Card::scope())]
    pub cards: HasMany<Card>,
}

#[redhaven_tenantry::tenant_model]
#[model]
#[derive(Deserialize)]
pub struct Card {
    pub id: TenantKey,
    pub tenant_id: String,
    pub board_id: TenantKey,
    pub title: String,
    #[belongs_to(filter = Board::scope())]
    pub board: BelongsTo<Board>,
}

/// A tenant model whose table has no check that each key starts with its row's tenant.
#[redhaven_tenantry::tenant_model]
#[model]
pub struct Label {
    pub id: TenantKey,
    pub tenant_id: String,
    pub name: String,
}

laravel::db::migrations!(fn key_migrations = "tests/migrations/keys");

/// An application with one database, in which `boards`, `cards`, and `labels` are tables with
/// tenant keys.
fn app() -> Application {
    common::configure()
        .with_migrations(key_migrations())
        .with_providers(|providers| {
            let tenantry = TenantryServiceProvider::new()
                .tenant_model::<Board>()
                .tenant_model::<Card>()
                .tenant_model::<Label>();
            providers.add(tenantry);
        })
        .refresh_database()
        .create()
}

async fn show(board: Ours<Board>) -> String {
    board.name.clone()
}

async fn plain(board: Board) -> String {
    board.name
}

/// The application of `app`, in which the header `X-Tenant` names the tenant, with routes that
/// find a board by the key in the URL.
fn with_routes() -> Application {
    common::configure()
        .with_migrations(key_migrations())
        .with_providers(|providers| {
            let tenantry = TenantryServiceProvider::new()
                .tenant_model::<Board>()
                .tenant_model::<Card>()
                .tenant_model::<Label>()
                .identify(by::header("X-Tenant"));
            providers.add(tenantry);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/boards/{board}", show);
                route.get("/plain/{board}", plain);
            });
        })
        .refresh_database()
        .seed(async || {
            tenants::create().id(acme()).await?;
            tenants::create().id(globex()).await?;
            Ok(())
        })
        .create()
}

fn acme() -> redhaven_tenantry::TenantId {
    tenant_id("acme")
}

fn globex() -> redhaven_tenantry::TenantId {
    tenant_id("globex")
}

/// The name of the board with the key `key`, read in `central`.
async fn name_of(key: &TenantKey) -> laravel::Result<String> {
    let board = central(|| Board::find_or_fail(key.clone())).await?;
    Ok(board.name)
}

/// The statements that reach the database and write a row.
fn writes(statements: &[String]) -> Vec<String> {
    statements
        .iter()
        .filter(|sql| {
            let sql = sql.trim_start().to_ascii_lowercase();
            sql.starts_with("update") || sql.starts_with("delete") || sql.starts_with("insert")
        })
        .cloned()
        .collect()
}

#[laravel::test(app = app)]
async fn a_model_with_a_tenant_key_works_by_its_key_in_its_tenant(
    _app: Application,
) -> laravel::Result<()> {
    run(acme(), || async {
        let mut board = create!(Board { name: "Roadmap" }).await?;
        assert_eq!(board.id.tenant(), &acme());
        assert_eq!(board.tenant_id, "acme");

        let found = Board::find(board.id.clone()).await?;
        assert_eq!(found.map(|found| found.name), Some("Roadmap".to_owned()));
        assert_eq!(Board::find_or_fail(board.id.clone()).await?.name, "Roadmap");
        board.refresh().await?;

        update!(board { name: "Plan" }).await?;
        assert_eq!(Board::find_or_fail(board.id.clone()).await?.name, "Plan");

        Box::pin(board.update_values(values! { name: "Final" })).await?;
        assert_eq!(board.name, "Final");

        let key = board.id.clone();
        board.delete().await?;
        assert!(Board::find(key).await?.is_none());
        Ok(())
    })
    .await
}

#[laravel::test(app = app)]
async fn a_model_with_the_key_of_another_tenant_fails_before_any_write(
    _app: Application,
) -> laravel::Result<()> {
    let globex_board = run(globex(), || create!(Board { name: "Globex" })).await?;
    let body = serde_json::to_value(&globex_board)?;
    let forged = || serde_json::from_value::<Board>(body.clone());
    let statements = statements();

    run(acme(), || async {
        let mut saved = forged()?;
        let mut updated = forged()?;
        assert_stopped!(
            Error::OtherTenant { .. },
            [
                update!(saved { name: "Taken" }),
                updated.update_values(values! { name: "Taken" }),
                forged()?.delete(),
                Board::find(globex_board.id.clone()),
            ]
        );
        let error = forged()?.delete().await.unwrap_err();
        let column = match error.downcast_ref::<Error>() {
            Some(Error::OtherTenant { column, .. }) => column.as_str(),
            _ => "",
        };
        assert_eq!(column, "id", "{error}");
        Ok::<_, laravel::Error>(())
    })
    .await?;

    assert_eq!(writes(&statements.lock().unwrap()), [""; 0]);
    assert_eq!(name_of(&globex_board.id).await?, "Globex");
    Ok(())
}

/// The names of the labels, read in `central`, in order.
async fn labels() -> laravel::Result<Vec<String>> {
    let mut names = central(|| Label::query().pluck(Label::name)).await?;
    names.sort();
    Ok(names)
}

/// `labels` has no check, so only the guard keeps a key of another tenant out of it.
#[laravel::test(app = app)]
async fn an_insert_with_the_key_of_another_tenant_fails_before_any_write(
    _app: Application,
) -> laravel::Result<()> {
    let theirs = || {
        row!(Label {
            id: TenantKey::of(globex()),
            tenant_id: "acme",
            name: "Theirs"
        })
    };
    let ours = || {
        row!(Label {
            id: TenantKey::of(acme()),
            tenant_id: "acme",
            name: "Ours"
        })
    };
    let statements = statements();

    run(acme(), || async {
        let raw = values! { id: TenantKey::of(globex()), tenant_id: "acme", name: "Theirs" };
        assert_stopped!(
            Error::OtherTenant { .. },
            [
                create!(Label {
                    id: TenantKey::of(globex()),
                    name: "Theirs"
                }),
                Label::insert([theirs()]),
                Label::insert([ours(), theirs()]),
                Label::upsert([theirs()], [Label::id], [Label::name]),
                db::table("labels").insert(raw),
            ]
        );
        let error = Label::insert([ours(), theirs()]).await.unwrap_err();
        let column = match error.downcast_ref::<Error>() {
            Some(Error::OtherTenant { table, column, .. }) => format!("{table}.{column}"),
            _ => String::new(),
        };
        assert_eq!(column, "labels.id", "{error}");
        Ok::<_, laravel::Error>(())
    })
    .await?;

    assert_eq!(writes(&statements.lock().unwrap()), [""; 0]);
    assert_eq!(labels().await?, [""; 0]);
    Ok(())
}

/// A key writes its text into the insert, so the guard reads its tenant there too.
#[laravel::test(app = app)]
async fn an_insert_with_a_key_of_the_tenant_passes(_app: Application) -> laravel::Result<()> {
    let statements = statements();

    run(acme(), || async {
        let created = create!(Label { name: "Created" }).await?;
        assert_eq!(created.id.tenant(), &acme());
        create!(Label {
            id: TenantKey::of(acme()),
            name: "Given"
        })
        .await?;
        let keys = [TenantKey::of(acme()), TenantKey::of(acme())];
        let rows = keys.iter().map(|id| {
            row!(Label {
                id,
                tenant_id: "acme",
                name: "Inserted"
            })
        });
        assert_eq!(Label::insert(rows).await?, 2);
        let raw = values! { id: TenantKey::of(acme()), tenant_id: "acme", name: "Raw" };
        db::table("labels").insert(raw).await?;
        Ok::<_, laravel::Error>(())
    })
    .await?;

    assert_eq!(
        labels().await?,
        ["Created", "Given", "Inserted", "Inserted", "Raw"]
    );
    let inserts: Vec<String> = writes(&statements.lock().unwrap())
        .into_iter()
        .filter(|sql| sql.contains("labels"))
        .collect();
    assert_eq!(inserts.len(), 4, "{inserts:#?}");
    for insert in &inserts {
        assert!(insert.contains("'acme."), "{insert}");
    }
    Ok(())
}

#[laravel::test(app = app)]
async fn an_insert_by_a_bound_key_or_without_a_key_is_stopped(
    _app: Application,
) -> laravel::Result<()> {
    run(acme(), || async {
        let key = TenantKey::of(acme());
        assert_stopped!(
            Error::Unscoped {
                condition: TenantCondition::BoundKey,
                ..
            },
            [
                db::table("labels").insert(values! { id: &key, tenant_id: "acme", name: "Bound" }),
                db::table("labels")
                    .insert(values! { id: key.as_str(), tenant_id: "acme", name: "Bound" }),
            ]
        );

        let keyless = db::table("labels").insert(values! { tenant_id: "acme", name: "None" });
        let error = keyless.await.unwrap_err();
        let column = match error.downcast_ref::<Error>() {
            Some(Error::UnscopedInsert { column, .. }) => column.as_str(),
            _ => "",
        };
        assert_eq!(column, "id", "{error}");
        assert!(
            error.to_string().ends_with(
                "into the tenant table `labels` sets no `id`; create the row with `create!` of a \
                 tenant model, which sets it, or set it in the insert: the tenant column to the \
                 tenant's ID, which `redhaven_tenantry::id` returns, and a tenant key to a key of \
                 the tenant, which `TenantKey::of` returns"
            ),
            "{error}"
        );

        create!(Board { name: "Roadmap" }).await?;
        let boards = db::table("boards")
            .select(["id", "tenant_id", "name"])
            .filter(redhaven_tenantry::scope(col("tenant_id")));
        let copy = db::table("labels").insert_using(["id", "tenant_id", "name"], boards);
        assert_stopped!(Error::Unchecked { .. }, [copy]);

        db::table("labels")
            .insert(values! { id: key, tenant_id: "acme", name: "Text" })
            .await?;
        Ok::<_, laravel::Error>(())
    })
    .await?;

    assert_eq!(labels().await?, ["Text"]);
    Ok(())
}

/// `central` and the work outside both `run` and `central` don't check the key of an insert, so
/// only the table's check refuses a key of another tenant there.
#[laravel::test(app = app)]
async fn an_insert_outside_a_tenant_writes_any_key(_app: Application) -> laravel::Result<()> {
    let theirs = |name| {
        row!(Label {
            id: TenantKey::of(globex()),
            tenant_id: "acme",
            name
        })
    };
    central(|| Label::insert([theirs("Central")])).await?;
    Label::insert([theirs("Outside")]).await?;
    assert_eq!(labels().await?, ["Central", "Outside"]);

    let refused = row!(Board {
        id: TenantKey::of(globex()),
        tenant_id: "acme",
        name: "Outside"
    });
    let error = Board::insert([refused]).await.unwrap_err();
    assert!(error.to_string().contains("boards_tenant_key"), "{error}");
    Ok(())
}

/// The key of each row is the tenant's, so on PostgreSQL and SQLite an upsert by the key updates
/// only the row with that key. With the table's check, that row is the tenant's. MySQL and MariaDB
/// update the row of any unique key.
#[laravel::test(app = app)]
async fn an_upsert_by_a_key_of_the_tenant_passes_on_postgres_and_sqlite(
    _app: Application,
) -> laravel::Result<()> {
    let upsert = |id: &TenantKey, name: &'static str| {
        let row = row!(Board {
            id,
            tenant_id: "acme",
            name
        });
        Board::upsert([row], [Board::id], [Board::name])
    };
    let driver = db::default_connection()?.driver();

    run(acme(), || async {
        let board = create!(Board { name: "Roadmap" }).await?;
        let upserted = upsert(&board.id, "Plan").await;
        let added = upsert(&TenantKey::of(acme()), "Added").await;
        let names = || Board::ours().pluck(Board::name);
        match driver {
            db::Driver::Postgres | db::Driver::Sqlite => {
                upserted?;
                added?;
                let mut names = names().await?;
                names.sort();
                assert_eq!(names, ["Added", "Plan"]);
            }
            db::Driver::MySql | db::Driver::MariaDb => {
                for error in [upserted.unwrap_err(), added.unwrap_err()] {
                    assert!(
                        matches!(
                            error.downcast_ref::<Error>(),
                            Some(Error::Unscoped {
                                condition: TenantCondition::AnyUniqueKey,
                                ..
                            })
                        ),
                        "{error}"
                    );
                }
                assert_eq!(names().await?, ["Roadmap"]);
            }
        }
        Ok::<_, laravel::Error>(())
    })
    .await
}

#[laravel::test(app = app)]
async fn a_bound_key_is_stopped_on_a_table_with_tenant_keys(
    _app: Application,
) -> laravel::Result<()> {
    run(acme(), || async {
        let board = create!(Board { name: "Roadmap" }).await?;
        let key = &board.id;
        assert_stopped!(
            Error::Unscoped {
                condition: TenantCondition::BoundKey,
                ..
            },
            [
                Board::find(key),
                Board::query()
                    .filter(Board::id.eq(key))
                    .update()
                    .name("Lost"),
                db::table("boards")
                    .filter(col("id").eq(key.as_str()))
                    .delete(),
            ]
        );
        let error = Board::find(key).await.unwrap_err().to_string();
        assert!(
            error.ends_with(
                "uses the tenant table `boards` with a bound key in place of a `tenant_id` \
                 condition, so the guard can't read the tenant of the key; pass the `TenantKey` \
                 itself, which writes its text, such as `find(key)` in place of `find(&key)`, or \
                 start the query from the tenant model's `ours()`"
            ),
            "{error}"
        );

        assert_eq!(Board::ours().find_or_fail(key).await?.name, "Roadmap");
        assert_eq!(name_of(key).await?, "Roadmap");
        Ok(())
    })
    .await
}

/// The guard reads one key, not a list of them, so a read by a list of keys needs the tenant
/// condition.
#[laravel::test(app = app)]
async fn a_read_by_a_list_of_keys_needs_the_tenant_condition(
    _app: Application,
) -> laravel::Result<()> {
    run(acme(), || async {
        let roadmap = create!(Board { name: "Roadmap" }).await?;
        let plan = create!(Board { name: "Plan" }).await?;
        let keys = [roadmap.id.clone(), plan.id.clone()];
        assert_stopped!(
            Error::Unscoped {
                condition: TenantCondition::Missing,
                ..
            },
            [Board::query().find_many(keys.clone())]
        );
        assert_eq!(Board::ours().find_many(keys).await?.len(), 2);
        Ok(())
    })
    .await
}

/// A key needs a tenant, so a create outside `run` fails on the tenant model's hook, before the
/// model asks for a key.
#[laravel::test(app = app)]
async fn a_create_outside_a_tenant_fails_with_no_tenant(_app: Application) -> laravel::Result<()> {
    assert_stopped!(
        Error::NoTenant,
        [
            central(|| create!(Board { name: "Central" })),
            create!(Board { name: "Outside" }),
        ]
    );
    let boards = central(|| Board::query().get()).await?;
    assert!(boards.is_empty());
    Ok(())
}

#[laravel::test(app = app)]
async fn an_update_that_sets_the_key_is_stopped(_app: Application) -> laravel::Result<()> {
    run(acme(), || async {
        let mut board = create!(Board { name: "Roadmap" }).await?;
        let key = board.id.clone();
        let error = update!(board {
            id: TenantKey::of(acme())
        })
        .await
        .unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<Error>(),
                Some(Error::MovesRows { table, column, .. }) if table == "boards" && column == "id"
            ),
            "{error}"
        );
        assert_eq!(name_of(&key).await?, "Roadmap");
        Ok(())
    })
    .await
}

#[laravel::test(app = app)]
async fn the_database_refuses_a_row_whose_key_names_another_tenant(
    _app: Application,
) -> laravel::Result<()> {
    let random = "01jf3k5f0v8xg1m7c9q2r4t6yw";
    let insert = |id: String, tenant: &str| {
        let row = values! { id: id, tenant_id: tenant, name: "Raw" };
        central(|| db::table("boards").insert(row))
    };

    for (key, tenant) in [
        (TenantKey::of(globex()).to_string(), "acme"),
        (format!("acme_x.{random}"), "acme"),
        (format!("acme-x.{random}"), "acme"),
        (format!("acme.{random}"), "acme_x"),
        (format!("acme.{random}"), "acm"),
        (format!("acme{random}"), "acme"),
    ] {
        let error = insert(key.clone(), tenant).await.unwrap_err();
        assert!(error.downcast_ref::<Error>().is_none(), "{error}");
        assert!(
            error.to_string().contains("boards_tenant_key"),
            "{key}: {error}"
        );
    }
    let refused = row!(Board {
        id: TenantKey::of(globex()),
        tenant_id: "acme",
        name: "Raw"
    });
    let error = central(|| Board::insert([refused])).await.unwrap_err();
    assert!(error.to_string().contains("boards_tenant_key"), "{error}");

    insert(format!("acme.{random}"), "acme").await?;
    let key: TenantKey = format!("acme.{random}").parse()?;
    assert_eq!(name_of(&key).await?, "Raw");
    Ok(())
}

/// `numbered_boards` has an integer tenant column, as an app whose tenants have numbers.
#[laravel::test(app = app)]
async fn the_check_takes_a_tenant_column_of_integers(_app: Application) -> laravel::Result<()> {
    let random = "01jf3k5f0v8xg1m7c9q2r4t6yw";
    let insert = |id: String, tenant: i64| {
        let row = values! { id: id, tenant_id: tenant, name: "Numbered" };
        central(|| db::table("numbered_boards").insert(row))
    };

    for key in [
        format!("8.{random}"),
        format!("70.{random}"),
        format!("7{random}"),
    ] {
        let error = insert(key.clone(), 7).await.unwrap_err();
        assert!(
            error.to_string().contains("numbered_boards_tenant_key"),
            "{key}: {error}"
        );
    }

    insert(format!("7.{random}"), 7).await?;
    let names: Vec<String> = central(|| {
        db::table("numbered_boards")
            .filter(col("tenant_id").eq(7))
            .pluck("name")
    })
    .await?;
    assert_eq!(names, ["Numbered"]);
    Ok(())
}

#[test]
fn a_key_with_a_quote_a_space_or_a_semicolon_fails_to_parse() {
    let random = "01jf3k5f0v8xg1m7c9q2r4t6yw";
    let key: TenantKey = format!("acme.{random}").parse().unwrap();
    assert_eq!(key.tenant(), &tenant_id("acme"));
    assert_eq!(key.as_str(), format!("acme.{random}"));
    let read: TenantKey = serde_json::from_value(serde_json::json!(key.as_str())).unwrap();
    assert_eq!(read, key);

    for text in [
        format!("acme.{random}'"),
        "acme.01jf3k5f0v8xg1m7c9q2r4t6y'".to_owned(),
        format!("acme'.{random}"),
        "acme.01jf3k5f0v8xg1m7c9q2r4t6 y".to_owned(),
        format!("acme .{random}"),
        "acme.01jf3k5f0v8xg1m7c9q2r4t6y;".to_owned(),
        format!("acme;.{random}"),
        format!("acme.{}", random.to_ascii_uppercase()),
        format!("ACME.{random}"),
        format!("acme.{random}0"),
        format!("acme.{}", &random[1..]),
        format!("acme:{random}"),
        format!(".{random}"),
        format!("acme.acme.{random}"),
        format!("acme{random}"),
        String::new(),
    ] {
        assert!(
            matches!(text.parse::<TenantKey>(), Err(Error::InvalidKey)),
            "{text}"
        );
        assert!(TenantKey::try_from(text.as_str()).is_err(), "{text}");
        assert!(TenantKey::try_from(text.clone()).is_err(), "{text}");
        let body = serde_json::json!({ "id": text, "tenant_id": "acme", "name": "Raw" });
        assert!(serde_json::from_value::<Board>(body).is_err(), "{text}");
    }
}

#[test]
fn a_new_key_starts_with_its_tenant_and_a_ulid_in_lower_case() {
    let key = TenantKey::of(tenant_id("acme_x"));
    let (tenant, random) = key.as_str().split_once('.').unwrap();
    assert_eq!(tenant, "acme_x");
    assert_eq!(random.len(), 26);
    assert_eq!(random, random.to_ascii_lowercase());
    assert_eq!(key.as_str().parse::<TenantKey>().unwrap(), key);
    assert_eq!(key.tenant(), &tenant_id("acme_x"));
    assert_eq!(key.as_ref(), key.as_str());
    assert_eq!(key.to_string(), key.as_str());
    assert_ne!(TenantKey::of(tenant_id("acme_x")), key);
    let longest = TenantKey::of(tenant_id("a".repeat(63)));
    assert_eq!(longest.as_str().len(), TenantKey::MAX_LENGTH as usize);
}

#[test]
#[should_panic(expected = "`TenantKey::check` takes the names of the key column")]
fn the_check_takes_names_without_quotes() {
    let _check = TenantKey::check("id", "tenant_id\"; drop table boards; --");
}

#[test]
fn a_name_of_the_check_starts_with_a_lower_case_letter_or_an_underscore() {
    let _check = TenantKey::check("_key", "team_id2");
    for (key, column) in [
        ("Id", "tenant_id"),
        ("1id", "tenant_id"),
        ("id", "\"tenant_id\""),
        ("id", ""),
    ] {
        let checked = std::panic::catch_unwind(|| TenantKey::check(key, column));
        assert!(checked.is_err(), "{key:?} and {column:?} need quotes");
    }
}

/// The framework writes a `TenantKey` as text in the queries of a relationship too, and the
/// relationship's filter adds the tenant condition.
#[laravel::test(app = app)]
async fn a_relationship_writes_a_tenant_key_as_text(_app: Application) -> laravel::Result<()> {
    let globex_board = run(globex(), || async {
        let board = create!(Board { name: "Globex" }).await?;
        create!(Card {
            board: &board,
            title: "Theirs"
        })
        .await?;
        Ok::<_, laravel::Error>(board)
    })
    .await?;
    let statements = statements();

    run(acme(), || async {
        let board = create!(Board { name: "Roadmap" }).await?;
        let card = create!(Card {
            board: &board,
            title: "Ours"
        })
        .await?;
        assert_eq!(card.board_id, board.id);

        let titles =
            |cards: Vec<Card>| cards.into_iter().map(|card| card.title).collect::<Vec<_>>();
        assert_eq!(titles(board.cards().get().await?), ["Ours"]);
        assert_eq!(card.board().first_or_fail().await?.name, "Roadmap");
        let boards = Board::ours().with(Board::cards).get().await?;
        assert_eq!(boards.len(), 1);
        let loaded = boards[0].cards.try_loaded().map(<[Card]>::to_vec);
        assert_eq!(loaded.map(titles), Some(vec!["Ours".to_owned()]));
        let cards = Card::ours().with(Card::board).get().await?;
        assert_eq!(cards.len(), 1);
        assert!(cards[0].board.try_loaded().is_some());
        assert!(Board::find(globex_board.id.clone()).await.is_err());

        let text = format!("'{}'", board.id);
        let written = statements.lock().unwrap().clone();
        let with_the_key = written.iter().filter(|sql| sql.contains(&text)).count();
        assert!(with_the_key >= 6, "{written:#?}");
        Ok::<_, laravel::Error>(())
    })
    .await
}

#[laravel::test(app = with_routes)]
async fn a_route_finds_a_model_by_the_tenant_key_in_its_url(
    app: Application,
) -> laravel::Result<()> {
    let ours = run(acme(), || create!(Board { name: "Roadmap" })).await?;
    let theirs = run(globex(), || create!(Board { name: "Globex" })).await?;
    let get = async |url: String| app.get(url).header("X-Tenant", "acme").await;
    assert_eq!(ours.to_route_param(), ours.id.as_str());

    let found = get(format!("/boards/{}", ours.id)).await;
    assert_eq!(found.assert_ok().text(), "Roadmap");
    let found = get(format!("/plain/{}", ours.id)).await;
    assert_eq!(found.assert_ok().text(), "Roadmap");

    get(format!("/boards/{}", theirs.id))
        .await
        .assert_not_found()
        .assert_dont_see("Globex");
    get(format!("/plain/{}", theirs.id))
        .await
        .assert_status(500)
        .assert_see("with the ID or a key of another tenant")
        .assert_dont_see("Globex");
    for text in [format!("{}%27", ours.id), "acme.roadmap".to_owned()] {
        get(format!("/boards/{text}")).await.assert_not_found();
    }
    Ok(())
}
