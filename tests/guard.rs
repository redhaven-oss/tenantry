mod common;

use std::panic::Location;

use common::{
    Deployment, Project, User, assert_stopped, names, panic_of, project, seed, statements,
};
use laravel::config::database::ConnectionConfig;
use laravel::db::{self, col};
use laravel::model::{Fill, create, model, row, update};
use laravel::routing::RouteModel;
use laravel::testing::prelude::*;
use redhaven_tenantry::{
    Error, Ours, TenantCondition, TenantModel, TenantTable, TenantryServiceProvider, central, run,
    scope,
};
use serde_json::json;

fn tenant(id: i64) -> db::Condition {
    Project::tenant_id.eq(id)
}

#[laravel::test(app = common::create)]
async fn a_query_without_the_tenant_is_stopped_before_the_database(
    _app: Application,
) -> laravel::Result<()> {
    seed().await?;
    let statements = statements();

    run(1, || async {
        assert_stopped!(
            Error::Unscoped { .. },
            [
                Project::query().get(),
                Project::query().count(),
                Project::find(3),
                Project::query().filter(Project::name.eq("Gamma")).first(),
                Project::query().update().name("Lost"),
                Project::query().delete(),
                db::table("projects").get::<(i64,)>(),
                db::query!("select * from projects").select(),
                User::query()
                    .join("projects", col("projects.user_id").eq(User::id))
                    .get(),
                User::query().has(User::unscoped_projects).get(),
                User::query().with(User::unscoped_projects).first(),
                User::query()
                    .filter(db::exists(
                        db::table("projects").filter(col("projects.user_id").eq(User::id))
                    ))
                    .get(),
            ]
        );
        // SQLite has no `truncate` statement, so there it is a `delete` of each row.
        assert_stopped!(
            Error::Unscoped { .. } | Error::Unchecked { .. },
            [Project::query().truncate()]
        );
        assert_stopped!(
            Error::UnscopedInsert { .. },
            [db::table("projects").insert(db::values! { user_id: 1, name: "Stray" })]
        );
        Ok(())
    })
    .await?;

    // The eager load reads its user first. On SQLite, `truncate` opens a transaction first.
    let reached: Vec<_> = statements.lock().unwrap().drain(..).collect();
    let reached = reached
        .iter()
        .filter(|sql| !["BEGIN IMMEDIATE", "ROLLBACK"].contains(&sql.as_str()));
    let reached: Vec<_> = reached.map(|sql| sql.replace(['`', '"'], "")).collect();
    assert_eq!(reached, ["select users.id, users.name from users limit 1"]);
    assert_eq!(names().await?, ["Alpha", "Beta", "Gamma"]);
    Ok(())
}

/// An application whose provider names no tenant table, so the guard knows `Project` only from its
/// attribute.
fn unnamed() -> Application {
    common::with_provider(TenantryServiceProvider::new())
}

#[laravel::test(app = unnamed)]
async fn a_tenant_model_that_the_provider_doesnt_name_is_stopped_before_the_database(
    _app: Application,
) -> laravel::Result<()> {
    let taylor = create!(User { name: "Taylor" }).await?;
    let statements = statements();
    let each_use = async || {
        assert_stopped!(
            Error::UnnamedTenantModel {
                model: "Project",
                ..
            },
            [
                Project::query().get(),
                Project::find(3),
                Project::query().update().name("Lost"),
                Project::query().delete(),
                Project::query().truncate(),
                Project::ours().get(),
                Project::query().filter(Project::scope()).count(),
                taylor.projects().get(),
                User::query().has(User::projects).get(),
                Project::insert([row!(Project {
                    tenant_id: 1,
                    user_id: taylor.id,
                    name: "Delta"
                })]),
                db::table("projects").get::<(i64,)>(),
                db::query!("select * from projects").select(),
            ]
        );
        Ok(())
    };

    run(1, &each_use).await?;
    central(&each_use).await?;
    each_use().await?;
    run(1, || async {
        assert_stopped!(
            Error::UnnamedTenantModel { .. },
            [
                create!(Project {
                    user_id: taylor.id,
                    name: "Delta"
                }),
                <Ours<Project> as RouteModel>::find(3),
            ]
        );
        Ok(())
    })
    .await?;

    // On SQLite, `truncate` opens a transaction first.
    let reached: Vec<_> = statements.lock().unwrap().drain(..).collect();
    let reached = reached
        .iter()
        .filter(|sql| !["BEGIN IMMEDIATE", "ROLLBACK"].contains(&sql.as_str()));
    assert_eq!(reached.count(), 0);
    let error = <Project as RouteModel>::find(3).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("add `.tenant_model::<Project>()` to the `TenantryServiceProvider`"),
        "{error}"
    );
    // Route model binding doesn't pass on its caller, so the error names no line of the framework.
    // `count` does.
    let of_the_framework = "the statement of a framework function, such as a model's `get` or \
                            `find`, uses `projects`";
    assert!(error.to_string().starts_with(of_the_framework), "{error}");
    let counted = Project::query().count().await.unwrap_err().to_string();
    let here = format!("the statement at {}:", file!());
    assert!(counted.starts_with(&here), "{counted}");
    Ok(())
}

/// The error of a query that the guard stopped without a tenant condition: what the query has in
/// its place, the place that the error names, and its message.
fn unscoped<T: std::fmt::Debug>(
    result: laravel::Result<T>,
) -> (TenantCondition, &'static Location<'static>, String) {
    let error = result.expect_err("the guard stops the query");
    let Some(&Error::Unscoped {
        condition,
        location,
        ..
    }) = error.downcast_ref::<Error>()
    else {
        panic!("{error}");
    };
    (condition, location, error.to_string())
}

/// [`unscoped`], for a query at the line `line` of this file.
fn unscoped_at<T: std::fmt::Debug>(
    result: laravel::Result<T>,
    line: u32,
) -> (TenantCondition, &'static Location<'static>, String) {
    let (condition, location, message) = unscoped(result);
    assert_eq!((location.file(), location.line()), (file!(), line));
    (condition, location, message)
}

/// Each way to leave out the tenant condition gets a message that names what the query has in
/// its place, and the fix for it.
#[laravel::test(app = common::create)]
async fn the_error_of_an_unscoped_query_names_its_cause_and_its_fix(
    _app: Application,
) -> laravel::Result<()> {
    seed().await?;
    let gamma = project("Gamma").await?;
    let before = Project::ours();
    let in_central = central(|| async { Project::ours() }).await;
    let in_run = "build the query in the closure of `redhaven_tenantry::run`";
    let loose = "with its `tenant_id` condition under `OR` or `NOT`, or other than \
                 `tenant_id = <the tenant>`, so it can reach the rows of other tenants; join \
                 `redhaven_tenantry::scope` to the other conditions with `&`, or give it a \
                 `filter` of its own";

    run(1, || async {
        let either = Project::query().filter(scope(Project::tenant_id) | Project::name.eq("Gamma"));
        let (condition, at, message) = unscoped_at(either.count().await, line!());
        assert_eq!(condition, TenantCondition::Loose);
        assert_eq!(
            message,
            format!("the query at {at} uses the tenant table `projects` {loose}")
        );
        let neither = Project::query().filter(!scope(Project::tenant_id));
        let (condition, at, message) = unscoped_at(neither.count().await, line!());
        assert_eq!(condition, TenantCondition::Loose);
        assert_eq!(
            message,
            format!("the query at {at} uses the tenant table `projects` {loose}")
        );

        let (condition, at, message) = unscoped_at(in_central.count().await, line!());
        assert_eq!(condition, TenantCondition::EachRow);
        assert_eq!(
            message,
            format!(
                "the query at {at} uses the tenant table `projects` with `1 = 1` in place of a \
                 `tenant_id` condition; `ours` and `scope` write `1 = 1` in `central`, so a query \
                 built in `central` has it; {in_run}"
            )
        );
        let (condition, at, message) = unscoped_at(before.count().await, line!());
        assert_eq!(condition, TenantCondition::NoRow);
        assert_eq!(
            message,
            format!(
                "the query at {at} uses the tenant table `projects` with `0 = 1` in place of a \
                 `tenant_id` condition; `ours` and `scope` write `0 = 1` outside both `run` and \
                 `central`, so a query built before `run` has it; {in_run}"
            )
        );

        let missing = "uses the tenant table `projects` without a `tenant_id` condition; start it \
                       from the tenant model's `ours()`, such as `ours().find(id)` in place of \
                       `find(id)`, or filter it with `redhaven_tenantry::scope`, or run it in \
                       `redhaven_tenantry::central`";
        let (condition, at, message) = unscoped_at(Project::query().count().await, line!());
        assert_eq!(condition, TenantCondition::Missing);
        assert_eq!(
            message,
            format!("the query at {at} {missing}; {UPDATE_VALUES}")
        );
        let (condition, at, message) = unscoped_at(Project::find(gamma).await, line!());
        assert_eq!(condition, TenantCondition::Missing);
        assert_eq!(
            message,
            format!("the query at {at} {missing}; {UPDATE_VALUES}")
        );
        // Route model binding doesn't pass on its caller, so the framework gives a line of its own.
        // The reload of a model's `update_values` comes from the line of the call, so only the
        // error of a line of the application names its fix.
        let (condition, at, found) = unscoped(<Project as RouteModel>::find(gamma).await);
        assert_eq!(condition, TenantCondition::Missing);
        assert_ne!(at.file(), file!());
        assert_eq!(
            found,
            format!(
                "the query of a framework function, such as a model's `get` or `find`, {missing}"
            )
        );
        Ok(())
    })
    .await
}

#[laravel::test(app = common::create)]
async fn a_statement_outside_a_tenant_is_stopped(_app: Application) -> laravel::Result<()> {
    seed().await?;

    let read = <Project as RouteModel>::find(3).await;
    let read = read.unwrap_err().to_string();
    assert_eq!(
        read,
        "the statement of a framework function, such as a model's `get` or `find`, uses the \
         tenant table `projects`, but no tenant is active; run it in `redhaven_tenantry::run`, \
         or in `redhaven_tenantry::central`"
    );
    assert_stopped!(
        Error::Outside { .. },
        [
            Project::query().get(),
            Project::query()
                .filter(redhaven_tenantry::scope(Project::tenant_id))
                .get(),
        ]
    );
    // SQLite has no `truncate` statement, so there it is a `delete` of each row. The guard can't
    // check a `truncate` for a tenant, so it stops it in `run` too, and names `central`.
    if db::default_connection()?.driver() == db::Driver::Sqlite {
        assert_stopped!(Error::Outside { .. }, [Project::query().truncate()]);
    } else {
        assert_stopped!(Error::Unchecked { .. }, [Project::query().truncate()]);
    }
    Ok(())
}

laravel::db::migrations!(fn migrations_that_rebuild = "tests/migrations/rebuild");

#[laravel::test]
async fn a_migration_that_rebuilds_a_tenant_table_runs_outside_central() -> laravel::Result<()> {
    let deployment = Deployment::new("rebuild");
    let app = deployment
        .configure()
        .with_migrations(migrations_that_rebuild())
        .with_providers(|providers| {
            providers.add(TenantryServiceProvider::new().tenant_model::<Project>());
        })
        .create();
    let test = async |_| {
        let connection = db::default_connection()?;
        let schema = || connection.schema();
        let kept = async || {
            let projects = central(|| Project::query().order_by(Project::id).get()).await?;
            let projects = projects
                .into_iter()
                .map(|project| (project.tenant_id, project.name));
            let indexed = schema().has_index("projects", ["tenant_id"]).await?;
            let keys = schema().foreign_keys("projects").await?;
            let keys = keys.into_iter().map(|key| (key.columns, key.foreign_table));
            Ok::<_, laravel::Error>((projects.collect::<Vec<_>>(), indexed, keys.collect()))
        };
        let projects = vec![(1, "Alpha".to_owned()), (2, "Gamma".to_owned())];
        let owner = (vec!["owner_id".to_owned()], "users".to_owned());
        assert_eq!(kept().await?, (projects.clone(), true, vec![owner.clone()]));
        if connection.driver() != db::Driver::Sqlite {
            return Ok(());
        }

        // SQLite copies each row of `projects` to drop the key too. In a tenant, the copy reads the
        // rows of every tenant, so the guard stops it. In `central`, it runs.
        let drop_the_key = || {
            schema().alter("projects", |table| {
                table.drop_foreign(["owner_id"]);
            })
        };
        let error = run(1, drop_the_key).await.unwrap_err();
        assert!(
            matches!(
                error.downcast_ref::<Error>(),
                Some(Error::Unscoped {
                    condition: TenantCondition::Missing,
                    ..
                })
            ),
            "{error}"
        );
        assert_eq!(kept().await?, (projects.clone(), true, vec![owner]));
        run(1, || central(drop_the_key)).await?;
        assert_eq!(kept().await?, (projects, true, Vec::new()));
        Ok(())
    };

    deployment.run(app, test).await
}

laravel::db::migrations!(fn migrations_that_change = "tests/migrations/change");

#[laravel::test]
async fn a_migration_that_changes_a_column_of_a_tenant_table_runs_outside_central()
-> laravel::Result<()> {
    let deployment = Deployment::new("comment");
    let app = deployment
        .configure()
        .with_migrations(migrations_that_change())
        .with_providers(|providers| {
            providers.add(TenantryServiceProvider::new().tenant_model::<Project>());
        })
        .create();
    let test = async |_| {
        let connection = db::default_connection()?;
        let driver = connection.driver();
        let schema = || connection.schema();
        let columns = schema().columns("projects").await?;
        let column = |name: &str| columns.iter().find(|column| column.name == name).unwrap();
        assert!(column("name").nullable);
        let code = (driver != db::Driver::Sqlite).then(|| "Each project's code".to_owned());
        assert_eq!(column("code").comment, code);

        // The guard can't read two statements, so they run in `central`: a table's comment in
        // `alter table` on MySQL and MariaDB, and on PostgreSQL the `alter sequence` that a change
        // of `id` sends. PostgreSQL writes a table's comment with `comment on table`.
        let describe = || {
            schema().alter("projects", |table| {
                table.comment("The projects of each tenant");
            })
        };
        if matches!(driver, db::Driver::MySql | db::Driver::MariaDb) {
            assert_stopped!(Error::Unchecked { .. }, [describe()]);
            central(describe).await?;
        } else {
            describe().await?;
        }
        let change_the_key = || {
            schema().alter("projects", |table| {
                table.id().change();
            })
        };
        if driver == db::Driver::Postgres {
            assert_stopped!(Error::Unchecked { .. }, [change_the_key()]);
            central(change_the_key).await?;
        }

        // In a tenant, a comment passes as the rest of the change does. SQLite copies each row of
        // `projects` to change the column, and the guard stops that copy in a tenant.
        let comment = || {
            schema().alter("projects", |table| {
                table.string("code").nullable().comment("The code").change();
            })
        };
        if driver == db::Driver::Sqlite {
            assert_stopped!(Error::Unscoped { .. }, [run(1, comment)]);
        } else {
            run(1, comment).await?;
            let columns = schema().columns("projects").await?;
            let code = columns.iter().find(|column| column.name == "code").unwrap();
            assert_eq!(code.comment.as_deref(), Some("The code"));
        }
        Ok(())
    };

    deployment.run(app, test).await
}

#[laravel::test(app = common::create)]
async fn a_query_with_the_tenant_runs(_app: Application) -> laravel::Result<()> {
    seed().await?;

    run(1, || async {
        let projects = Project::query().filter(tenant(1)).order_by(Project::id);
        assert_eq!(projects.pluck(Project::name).await?, ["Alpha", "Beta"]);
        assert_eq!(Project::query().filter(tenant(1)).count().await?, 2);
        let gamma = project("Gamma").await?;
        assert!(
            Project::query()
                .filter(tenant(1))
                .find(gamma)
                .await?
                .is_none()
        );

        let owners = User::query()
            .join("projects", col("projects.user_id").eq(User::id))
            .filter(col("projects.tenant_id").eq(1));
        assert_eq!(owners.pluck(User::name).await?, ["Taylor", "Taylor"]);
        let owners = User::query().filter(db::exists(
            db::table("projects")
                .filter(col("projects.user_id").eq(User::id))
                .filter(col("projects.tenant_id").eq(1)),
        ));
        assert_eq!(owners.pluck(User::name).await?, ["Taylor"]);

        Project::query()
            .filter(tenant(1))
            .update()
            .name("Ours")
            .await?;
        assert_eq!(names().await?, ["Ours", "Ours", "Gamma"]);
        Project::query().filter(tenant(1)).delete().await?;
        assert_eq!(names().await?, ["Gamma"]);
        Ok(())
    })
    .await
}

#[laravel::test(app = common::create)]
async fn a_model_that_was_read_saves_and_deletes_itself(_app: Application) -> laravel::Result<()> {
    seed().await?;

    run(1, || async {
        let alpha = project("Alpha").await?;
        let mut alpha = Project::query()
            .filter(tenant(1))
            .find_or_fail(alpha)
            .await?;
        update!(alpha { name: "Aleph" }).await?;
        assert_eq!(names().await?, ["Aleph", "Beta", "Gamma"]);
        alpha.delete().await?;
        assert_eq!(names().await?, ["Beta", "Gamma"]);
        Ok(())
    })
    .await
}

/// A form that fills a project, such as the input of a request.
#[derive(Fill)]
#[fills(Project)]
struct ProjectForm {
    tenant_id: i64,
    name: String,
}

/// The guard stops each update that sets the tenant column, so it relies on a save that writes
/// only the columns that changed.
#[laravel::test(app = common::create)]
async fn a_model_read_through_ours_saves_and_deletes_itself(
    _app: Application,
) -> laravel::Result<()> {
    seed().await?;
    let alpha = project("Alpha").await?;
    let unchanged = "\nA save of a model whose tenant column didn't change was stopped. The framework \
                     now writes a column that didn't change, so the guard can't tell a save from an \
                     update that moves a row. Change the rule of `sets` in crates/guard/src/lib.rs, \
                     and the README's section on the guard.\n";

    run(1, || async {
        let mut alpha = Project::ours().find_or_fail(alpha).await?;
        update!(alpha { name: "Aleph" }).await?;
        update!(alpha {
            tenant_id: 1,
            name: "Alef"
        })
        .await
        .expect(unchanged);
        let form = ProjectForm {
            tenant_id: 1,
            name: "Alpha".into(),
        };
        alpha.update().fill(form).await.expect(unchanged);
        assert_eq!(names().await?, ["Alpha", "Beta", "Gamma"]);
        alpha.delete().await?;
        assert_eq!(names().await?, ["Beta", "Gamma"]);
        Ok(())
    })
    .await
}

/// The fix that the error of a query without the tenant condition names for a model's
/// `update_values`.
const UPDATE_VALUES: &str = "if a model's `update_values` sent it, its update ran; update the row \
                             with `ours().filter(..).update_values(..)` in place of the model's \
                             `update_values`";

/// A model's `update_values` updates its row by its key, then reloads the model by its key alone,
/// from the line of the call. The guard passes the update and stops the reload, so the call
/// fails after its update ran. The update through `ours` is the way, and it reaches no row of
/// another tenant.
#[laravel::test(app = common::create)]
async fn a_models_update_values_fails_after_its_update_and_ours_updates_the_row(
    _app: Application,
) -> laravel::Result<()> {
    seed().await?;
    let alpha = project("Alpha").await?;
    let ours = || Project::ours().filter(Project::id.eq(alpha));

    run(1, || async {
        let mut model = Project::ours().find_or_fail(alpha).await?;
        let renamed = Box::pin(model.update_values(db::values! { name: "Aleph" })).await;
        let (condition, _, message) = unscoped_at(renamed, line!() - 1);
        assert_eq!(condition, TenantCondition::Missing);
        assert!(message.ends_with(UPDATE_VALUES), "{message}");
        assert_eq!(model.name, "Alpha");
        assert_eq!(names().await?, ["Aleph", "Beta", "Gamma"]);

        assert_eq!(ours().update_values(db::values! { name: "Alef" }).await?, 1);
        assert_eq!(ours().first_or_fail().await?.name, "Alef");
        Ok::<_, laravel::Error>(())
    })
    .await?;
    let lost = run(2, || ours().update_values(db::values! { name: "Lost" }));
    assert_eq!(lost.await?, 0);
    assert_eq!(names().await?, ["Alef", "Beta", "Gamma"]);
    Ok(())
}

/// A row stays with its tenant. Outside `central`, an update can't set the tenant column, whatever
/// the value. Nor can the update of an upsert.
#[laravel::test(app = common::create)]
async fn an_update_that_sets_the_tenant_column_is_stopped_before_the_database(
    _app: Application,
) -> laravel::Result<()> {
    let taylor = seed().await?.id;
    let (alpha, gamma) = (project("Alpha").await?, project("Gamma").await?);
    let to_tenant_2 = || {
        Project::query()
            .filter(Project::id.eq(alpha))
            .update()
            .tenant_id(2)
    };
    let tenants = || {
        central(|| {
            Project::query()
                .order_by(Project::id)
                .pluck(Project::tenant_id)
        })
    };

    run(1, || async {
        let mut model = Project::ours().find_or_fail(alpha).await?;
        let statements = statements();
        let row = |name| {
            row!(Project {
                id: alpha,
                tenant_id: 2,
                user_id: taylor,
                name
            })
        };
        let form = ProjectForm {
            tenant_id: 2,
            name: "Alpha".into(),
        };
        assert_stopped!(
            Error::MovesRows { .. },
            [
                Project::ours().update().tenant_id(2),
                Project::ours().update_values(db::values! { tenant_id: 2 }),
                to_tenant_2(),
                Project::query()
                    .filter(Project::id.eq(gamma))
                    .update()
                    .tenant_id(1),
                update!(model { tenant_id: 2 }),
                model.update().fill(form),
                Project::upsert([row("Alpha")], [Project::id], [Project::tenant_id]),
                Project::upsert(
                    [row("Alpha")],
                    [Project::id],
                    (Project::name, Project::tenant_id)
                ),
            ]
        );
        let error = Project::ours().update().tenant_id(2).await.unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("sets `tenant_id` of the tenant table `projects` in an update")
                && message.contains("move the rows in `redhaven_tenantry::central`"),
            "{message}"
        );
        let reached = statements.lock().unwrap().clone();
        let transaction = ["BEGIN", "ROLLBACK", "COMMIT"];
        assert!(
            reached
                .iter()
                .all(|sql| transaction.contains(&sql.as_str())),
            "{reached:?}"
        );
        Ok::<_, laravel::Error>(())
    })
    .await?;
    assert_eq!(tenants().await?, [1, 1, 2]);

    assert_eq!(central(to_tenant_2).await?, 1);
    assert_eq!(tenants().await?, [2, 1, 2]);
    let names = run(2, || {
        Project::ours().order_by(Project::id).pluck(Project::name)
    });
    assert_eq!(names.await?, ["Alpha", "Gamma"]);
    Ok(())
}

/// Whether the application's database is MySQL or MariaDB, whose upsert updates the row of any
/// unique key.
fn any_unique_key() -> laravel::Result<bool> {
    let driver = db::manager().connection("app")?.driver();
    Ok(matches!(driver, db::Driver::MySql | db::Driver::MariaDb))
}

/// An upsert finds the row that it updates by a unique key, and not by the tenant column. So in
/// tenant 1, an upsert with the key of tenant 2's row must not update that row.
#[laravel::test(app = common::create)]
async fn an_upsert_by_the_key_of_another_tenants_row_is_stopped(
    _app: Application,
) -> laravel::Result<()> {
    let taylor = seed().await?.id;
    let gamma = project("Gamma").await?;
    let statements = statements();

    let upserted = run(1, || {
        let row = row!(Project {
            id: gamma,
            tenant_id: 1,
            user_id: taylor,
            name: "Written by tenant 1"
        });
        Project::upsert([row], [Project::id], [Project::name])
    })
    .await;

    let reached = statements.lock().unwrap().clone();
    let names = names().await?;
    assert!(
        upserted.is_err(),
        "the upsert returned {upserted:?}, and the projects are {names:?}"
    );
    let (condition, _, message) = unscoped(upserted);
    let (expected, fix) = if any_unique_key()? {
        (
            TenantCondition::AnyUniqueKey,
            "with any unique key in place of a `tenant_id` condition: an upsert on MySQL or \
             MariaDB updates the row with the same value of any unique key, whatever its \
             `unique_by` names, and a replace deletes it, so it can reach the row of another \
             tenant; update the tenant's rows through `ours()`, and insert the new ones",
        )
    } else {
        (
            TenantCondition::UniqueKey,
            "with a unique key in place of a `tenant_id` condition, so the update of the upsert \
             can reach the row of another tenant; put `tenant_id` in its `unique_by`, with a \
             unique index on those columns, or update the tenant's rows through `ours()`, and \
             insert the new ones",
        )
    };
    assert_eq!(condition, expected);
    let fix = format!("uses the tenant table `projects` {fix}");
    assert!(message.ends_with(&fix), "{message}");
    assert_eq!(reached, Vec::<String>::new());
    assert_eq!(names, ["Alpha", "Beta", "Gamma"]);
    Ok(())
}

/// On PostgreSQL and SQLite, an upsert whose `unique_by` holds the tenant column updates only the
/// rows of the tenant. A row with the name of another tenant's project is a new project of the
/// tenant. MySQL and MariaDB update the row of any unique key, so there the guard stops it.
#[laravel::test(app = common::create)]
async fn an_upsert_by_a_unique_key_with_the_tenant_column_writes_only_the_tenants_rows(
    _app: Application,
) -> laravel::Result<()> {
    let taylor = seed().await?.id;
    let abigail = User::query().filter(User::name.eq("Abigail")).first();
    let abigail = abigail.await?.unwrap().id;
    let any_unique_key = any_unique_key()?;
    if !any_unique_key {
        let index =
            "create unique index projects_tenant_id_name_unique on projects (tenant_id, name)";
        db::connection("app")?.query(index).statement().await?;
    }

    let upserted = run(1, || {
        let row = |name| {
            row!(Project {
                tenant_id: 1,
                user_id: abigail,
                name
            })
        };
        let unique_by = (Project::tenant_id, Project::name);
        Project::upsert([row("Alpha"), row("Gamma")], unique_by, [Project::user_id])
    })
    .await;

    let projects = central(|| Project::query().order_by(Project::id).get()).await?;
    let projects: Vec<_> = projects
        .iter()
        .map(|project| (project.tenant_id, project.user_id, project.name.as_str()))
        .collect();
    if any_unique_key {
        assert_eq!(unscoped(upserted).0, TenantCondition::AnyUniqueKey);
        let seeded = [
            (1, taylor, "Alpha"),
            (1, taylor, "Beta"),
            (2, taylor, "Gamma"),
        ];
        assert_eq!(projects, seeded);
    } else {
        assert_eq!(upserted?, 2);
        assert_eq!(
            projects,
            [
                (1, abigail, "Alpha"),
                (1, taylor, "Beta"),
                (2, taylor, "Gamma"),
                (1, abigail, "Gamma")
            ]
        );
    }
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_new_model_is_the_only_row_that_is_read_by_its_key(
    _app: Application,
) -> laravel::Result<()> {
    let taylor = seed().await?;
    let gamma = project("Gamma").await?;

    run(1, || async {
        // MySQL returns no inserted row, so there the framework reads the new model by its key.
        let project = |name: &'static str| {
            create!(Project {
                user_id: taylor.id,
                name
            })
        };
        let (delta, zeta) = tokio::try_join!(project("Delta"), project("Zeta"))?;
        assert_eq!((delta.name, zeta.name), ("Delta".into(), "Zeta".into()));
        assert_stopped!(Error::Unscoped { .. }, [Project::find(gamma)]);

        let epsilon = row!(Project {
            tenant_id: 1,
            user_id: taylor.id,
            name: "Epsilon"
        });
        Project::insert([epsilon]).await?;
        assert_stopped!(Error::Unscoped { .. }, [Project::find(gamma)]);
        Ok(())
    })
    .await
}

/// After an insert on MySQL, the place in the code that inserted can read the new row by its key.
/// An insert on another database returns its row, so it lets no read through.
#[laravel::test(app = common::create)]
async fn only_an_insert_on_mysql_lets_a_read_by_the_key_through(
    _app: Application,
) -> laravel::Result<()> {
    let manager = db::manager();
    manager.add_connection("sqlite", ConnectionConfig::new("sqlite::memory:"));
    // The guard stops a statement before it reaches the database, so this MySQL needs no server.
    manager.add_connection(
        "mysql",
        ConnectionConfig::new("mysql://root@127.0.0.1:1/none"),
    );
    // Each statement comes from this one place in the code.
    let send = |connection: &str, sql: &'static str| {
        let connection = db::manager().connection(connection);
        async move { connection?.query(sql).statement().await.map(drop) }
    };

    run(1, || async {
        send(
            "sqlite",
            "create table projects (id integer primary key, tenant_id integer)",
        )
        .await?;
        send("sqlite", "insert into projects (tenant_id) values (1)").await?;
        assert_stopped!(
            Error::Unscoped { .. },
            [send("mysql", "select * from projects where id = 1")]
        );
        Ok(())
    })
    .await
}

#[laravel::test(app = common::create)]
async fn other_tables_and_central_work_are_not_guarded(_app: Application) -> laravel::Result<()> {
    seed().await?;

    assert_eq!(User::query().count().await?, 2);
    assert_eq!(central(|| Project::query().count()).await?, 3);
    let owners = User::query().has(User::unscoped_projects);
    assert_eq!(central(|| owners.count()).await?, 1);
    Ok(())
}

#[laravel::test(app = common::create)]
async fn a_query_built_in_central_work_but_awaited_outside_it_is_stopped(
    _app: Application,
) -> laravel::Result<()> {
    seed().await?;

    let query = central(|| async { Project::query() }).await;
    assert_stopped!(Error::Outside { .. }, [query.get()]);
    Ok(())
}

/// The framework's database assertions read the whole table, so they run in `central`.
#[laravel::test(app = common::create)]
async fn a_database_assertion_on_a_tenant_table_runs_in_central(
    app: Application,
) -> laravel::Result<()> {
    seed().await?;
    let assertions = || {
        [
            app.assert_database_count("projects", 3),
            app.assert_database_has("projects", json!({ "tenant_id": 2, "name": "Gamma" })),
            app.assert_database_missing("projects", json!({ "tenant_id": 1, "name": "Gamma" })),
        ]
    };

    for assertion in assertions() {
        assert_eq!(central(|| panic_of(assertion)).await, None);
    }
    for assertion in assertions() {
        let stopped = panic_of(assertion).await.expect("the assertion passed");
        assert!(
            stopped.contains("no tenant is active")
                && stopped.contains("`redhaven_tenantry::central`"),
            "{stopped}"
        );
    }
    for assertion in assertions() {
        let stopped = run(1, || async { Ok(panic_of(assertion).await) }).await?;
        let stopped = stopped.expect("the assertion passed");
        assert!(
            stopped.contains("without a `tenant_id` condition"),
            "{stopped}"
        );
    }
    Ok(())
}

#[model]
struct Document {
    #[key]
    uuid: String,
    team_id: i64,
    title: String,
}

/// An application in which `documents` names its own tenant column and its own key.
fn renamed() -> Application {
    let documents = TenantTable::new("documents").column("team_id").key("uuid");
    common::configure()
        .with_providers(|providers| {
            providers.add(TenantryServiceProvider::new().tenant_table(documents));
        })
        .refresh_database()
        .create()
}

#[laravel::test(app = renamed)]
async fn a_table_names_its_tenant_column_and_its_key(_app: Application) -> laravel::Result<()> {
    let ours = || Document::query().filter(scope(Document::team_id));

    run(1, || async {
        let mut plan = create!(Document {
            uuid: "a",
            team_id: 1,
            title: "Plan"
        })
        .await?;
        assert_eq!(ours().pluck(Document::title).await?, ["Plan"]);
        assert_eq!(run(2, || ours().count()).await?, 0);

        let error = Document::query().get().await.unwrap_err();
        assert!(error.to_string().contains("without a `team_id` condition"));
        let stray = db::table("documents").insert(db::values! { uuid: "b", title: "Stray" });
        let error = stray.await.unwrap_err().to_string();
        assert!(
            error.ends_with(
                "into the tenant table `documents` sets no `team_id`; create the row with `create!` \
                 of a tenant model, which sets it, or set it in the insert: the tenant column to the \
                 tenant's ID, which `redhaven_tenantry::id` returns, and a tenant key to a key of the \
                 tenant, which `TenantKey::of` returns"
            ),
            "{error}"
        );

        update!(plan { title: "Final" }).await?;
        assert_eq!(ours().pluck(Document::title).await?, ["Final"]);
        plan.delete().await?;
        assert_eq!(ours().count().await?, 0);
        Ok(())
    })
    .await
}

#[laravel::test(app = common::create)]
async fn a_query_of_another_tenant_is_stopped_for_a_negative_id(
    _app: Application,
) -> laravel::Result<()> {
    let taylor = seed().await?;
    let minus = || {
        create!(Project {
            user_id: taylor.id,
            name: "Minus"
        })
    };
    run(-5, minus).await?;
    run(i64::MIN, minus).await?;
    let ours = || Project::query().filter(scope(Project::tenant_id));

    for id in [-5, i64::MIN] {
        assert_eq!(run(id, || ours().pluck(Project::name)).await?, ["Minus"]);
    }
    assert_eq!(run(5, || ours().count()).await?, 0);
    let built = run(-5, || async { Ok(ours()) }).await?;
    assert_stopped!(Error::OtherTenant { .. }, [run(5, || built.get())]);
    Ok(())
}

/// An application in which `name` is the tenant column of `projects`. It stands in for the
/// column of a tenant with a text ID.
fn named() -> Application {
    let projects = TenantTable::new("projects").column("name");
    common::configure()
        .with_providers(|providers| {
            providers.add(TenantryServiceProvider::new().tenant_table(projects));
        })
        .refresh_database()
        .create()
}

#[laravel::test(app = named)]
async fn a_query_of_another_tenant_is_stopped_for_a_text_id(
    _app: Application,
) -> laravel::Result<()> {
    let taylor = seed().await?;
    let ids = ["delta", "a-b_c9", "-", "--", "007", "7", "07", "7-b", "7e0"];
    let rows = ids.iter().map(|&name| {
        row!(Project {
            tenant_id: 3,
            user_id: taylor.id,
            name
        })
    });
    Project::insert(rows).await?;
    let ours = || Project::query().filter(scope(Project::name));

    for id in ids {
        let names = run(common::tenant_id(id), || ours().pluck(Project::name)).await?;
        assert_eq!(names, [id]);
    }
    let built = run(common::tenant_id("delta"), || async { Ok(ours()) }).await?;
    assert_stopped!(
        Error::OtherTenant { .. },
        [run(common::tenant_id("epsilon"), || built.get())]
    );
    Ok(())
}

/// `scope` writes an ID into the SQL with no escape. So each character that an ID can hold must
/// read back as itself from the database.
#[laravel::test(app = named)]
async fn each_character_of_an_id_reads_back_from_the_sql(_app: Application) -> laravel::Result<()> {
    let taylor = seed().await?;
    let characters: Vec<String> = (0..=u8::MAX)
        .map(|byte| char::from(byte).to_string())
        .filter(|text| text.parse::<redhaven_tenantry::TenantId>().is_ok())
        .collect();
    assert_eq!(
        characters.len(),
        38,
        "\nAn ID can hold a new character. `TenantId::literal` in src/tenant.rs writes an ID into \
         the SQL with no escape. Check that the new character needs none in a quoted literal on \
         each database, and that the default collations of MySQL and MariaDB compare it equal to \
         no other character, as they do `A` and `a`. Then change this number.\n"
    );
    let rows = characters.iter().map(|name| {
        row!(Project {
            tenant_id: 3,
            user_id: taylor.id,
            name
        })
    });
    Project::insert(rows).await?;
    let ours = || Project::query().filter(scope(Project::name));

    for id in &characters {
        let names = run(common::tenant_id(id), || ours().pluck(Project::name)).await?;
        assert_eq!(names, [id.as_str()], "the ID {id:?}");
    }
    Ok(())
}

/// The guard's promise, checked by the database: a statement that the guard lets through in
/// tenant 1 touches no row of another tenant. The statements come from a small grammar, and bind
/// no value. For each one, the database counts the rows of other tenants that it touches.
#[laravel::test(app = common::create)]
#[expect(
    clippy::disallowed_types,
    reason = "the test sends SQL that it generates, with no value from outside the test"
)]
async fn a_statement_that_the_guard_passes_touches_only_the_rows_of_its_tenant(
    _app: Application,
) -> laravel::Result<()> {
    use laravel::db::AssertSqlSafe;

    let taylor = seed().await?.id;
    central(|| {
        Project::insert([row!(Project {
            tenant_id: 3,
            user_id: taylor,
            name: "Delta"
        })])
    })
    .await?;
    let gamma = project("Gamma").await?;
    let app = db::manager().connection("app")?;

    let (mut passed, mut stopped, mut foreign) = (0, 0, 0);
    let mut broken = Vec::new();
    for (statement, probe) in grammar(taylor, gamma, app.driver()) {
        let count = central(|| app.query(AssertSqlSafe(probe)).scalar::<i64>()).await?;
        let others = count.unwrap_or_default();
        let sent = run(1, || async {
            let query = app.query(AssertSqlSafe(statement.clone()));
            if statement.starts_with("SELECT") {
                query.select().await.map(drop)
            } else {
                query.statement().await.map(drop)
            }
        });
        let guarded = match sent.await {
            Ok(()) => false,
            Err(error) if error.downcast_ref::<Error>().is_some() => true,
            Err(error) => return Err(error),
        };
        if guarded {
            stopped += 1;
        } else {
            passed += 1;
            if statement.starts_with("DELETE") {
                restore(taylor).await?;
            }
        }
        if others > 0 {
            foreign += 1;
            if !guarded {
                broken.push(format!("{statement}  -- {others} rows of other tenants"));
            }
        }
    }

    assert!(
        broken.is_empty(),
        "the guard passed statements on the rows of other tenants:\n{}",
        broken.join("\n")
    );
    assert!(
        passed > 0 && stopped > 0 && foreign > 0,
        "the grammar misses a case"
    );
    Ok(())
}

/// Statements on `projects`, each with a query that counts the rows of tenants other than 1 that
/// it touches. The upserts and replaces come first, with the `id` of tenant 2's `gamma`, before a
/// delete gives the projects new IDs.
fn grammar(user: i64, gamma: i64, driver: db::Driver) -> Vec<(String, String)> {
    let conditions = |on: &str| {
        let atoms = [
            format!("{on}tenant_id = '1'"),
            format!("{on}tenant_id = '2'"),
            format!("{on}tenant_id = 1"),
            format!("{on}tenant_id <> 1"),
            format!("{on}tenant_id > 0"),
            format!("{on}tenant_id IN (1, 2)"),
            format!("{on}tenant_id = {on}tenant_id"),
            format!("{on}name = 'Alpha'"),
            format!("{on}user_id = {user}"),
            "1 = 1".to_owned(),
        ];
        let mut conditions = Vec::new();
        for (at, a) in atoms.iter().enumerate() {
            conditions.push(a.clone());
            conditions.push(format!("NOT ({a})"));
            for b in &atoms[at..] {
                conditions.push(format!("({a}) AND ({b})"));
                conditions.push(format!("({a}) OR ({b})"));
            }
        }
        conditions
    };

    let mut statements = Vec::new();
    let row = format!(
        "INTO projects (id, tenant_id, user_id, name) VALUES ({gamma}, 1, {user}, 'Upserted')"
    );
    let probe = |condition: &str| {
        format!(
            "SELECT COUNT(*) FROM projects WHERE id = {gamma} AND ({condition}) AND tenant_id <> 1"
        )
    };
    let mut by_any_key = Vec::new();
    if let db::Driver::MySql | db::Driver::MariaDb = driver {
        by_any_key.push(format!(
            "INSERT {row} ON DUPLICATE KEY UPDATE name = VALUES(name)"
        ));
        by_any_key.push(format!("REPLACE {row}"));
    } else {
        let upsert = format!("INSERT {row} ON CONFLICT (id) DO UPDATE SET name = excluded.name");
        statements.push((upsert.clone(), probe("1 = 1")));
        for condition in conditions("projects.") {
            statements.push((format!("{upsert} WHERE {condition}"), probe(&condition)));
        }
    }
    if driver == db::Driver::Sqlite {
        let alpha = "tenant_id = '1' AND name = 'Alpha'";
        by_any_key.extend([
            format!("REPLACE {row}"),
            format!("INSERT OR REPLACE {row}"),
            format!("UPDATE OR REPLACE projects SET id = {gamma} WHERE {alpha}"),
        ]);
    }
    let by_any_key = by_any_key.into_iter().map(|sql| (sql, probe("1 = 1")));
    statements.extend(by_any_key);
    for condition in conditions("") {
        let probe = format!("SELECT COUNT(*) FROM projects WHERE ({condition}) AND tenant_id <> 1");
        for statement in [
            format!("SELECT id FROM projects WHERE {condition}"),
            format!("UPDATE projects SET name = name WHERE {condition}"),
            format!("DELETE FROM projects WHERE {condition}"),
        ] {
            statements.push((statement, probe.clone()));
        }
    }
    for condition in conditions("p.") {
        let join = "FROM users u JOIN projects p ON p.user_id = u.id";
        statements.push((
            format!("SELECT u.name {join} WHERE {condition}"),
            format!("SELECT COUNT(*) {join} WHERE ({condition}) AND p.tenant_id <> 1"),
        ));
    }
    for condition in conditions("projects.") {
        statements.push((
            format!(
                "SELECT name FROM users WHERE EXISTS \
                 (SELECT 1 FROM projects WHERE projects.user_id = users.id AND {condition})"
            ),
            format!(
                "SELECT COUNT(*) FROM users JOIN projects ON projects.user_id = users.id \
                 WHERE ({condition}) AND projects.tenant_id <> 1"
            ),
        ));
    }
    statements
}

/// Puts back the projects that a statement could delete: Alpha and Beta of tenant 1, Gamma of
/// tenant 2, and Delta of tenant 3.
async fn restore(user_id: i64) -> laravel::Result<()> {
    let project = |tenant_id, name: &str| {
        row!(Project {
            tenant_id,
            user_id,
            name
        })
    };
    central(|| async {
        Project::query().delete().await?;
        Project::insert([
            project(1, "Alpha"),
            project(1, "Beta"),
            project(2, "Gamma"),
            project(3, "Delta"),
        ])
        .await
    })
    .await
    .map(drop)
}
