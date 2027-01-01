//! Rules for the shape of `src/`, read from its syntax. Each failure says how to fix it.

use std::collections::BTreeSet;
use std::fs;

use proc_macro2::{TokenStream, TokenTree};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Item, UseTree};

#[path = "architecture/model.rs"]
mod model;
#[path = "architecture/shape.rs"]
mod shape;

use model::Model;
use shape::{Library, Surface, expand, last};

/// The modules of `src/`, from the bottom layer up. A module uses only the modules below it.
const LAYERS: [&str; 14] = [
    "tenant",
    "key",
    "model",
    "binding",
    "host",
    "guard",
    "migrator",
    "database",
    "tables",
    "registry",
    "identify",
    "impersonation",
    "stub",
    "commands",
];

/// The framework's surfaces, and the only modules that use each one.
const SURFACES: [Surface; 11] = [
    (
        "redhaven_tenant_contract",
        &["registry", "tenant"],
        "`src/tenant.rs` enters the scope of `redhaven-tenant-contract`, and `src/registry.rs` submits \
         Tenantry's `Tenancy` with its visits and reads the tenant tables of packages for \
         `tenants::delete`. Add what you need to one of them.",
    ),
    (
        "sqlparser",
        &[],
        "Only the crate `redhaven-tenantry-guard` parses SQL. Ask its `Guard` instead of parsing \
         the SQL again.",
    ),
    (
        "redhaven_tenantry_guard",
        &["guard"],
        "`src/guard.rs` is the one way in to the guard crate. Add what you need there.",
    ),
    (
        "redhaven_tenantry_host",
        &["host"],
        "`src/host.rs` is the one way in to the host crate. Use `crate::host`.",
    ),
    (
        "redhaven_tenantry_macros",
        &["migrator", "model"],
        "`src/model.rs` is the way in to the attributes of tenant models, and `src/migrator.rs` \
         to `tenant_migrations!`. Re-export what you need in one of them.",
    ),
    (
        "redhaven_tenantry_database_url",
        &["database"],
        "Only `src/database.rs` builds the URLs of databases. Add what you need there.",
    ),
    (
        "laravel_database",
        &[],
        "`laravel_database` is the framework's own crate, outside its public API, so a release \
         can change it. No module of src/ uses it. Build what you need from the public API of \
         `laravel`. Only tests/migrator.rs uses the crate, to compare its migrator with Tenantry's.",
    ),
    (
        "laravel::console",
        &["commands"],
        "Console commands live in `src/commands.rs`.",
    ),
    (
        "laravel::http",
        &["identify", "impersonation"],
        "Requests are read in `src/identify.rs`. Give the code what it needs from the request, \
         such as the tenant's ID, not the request.",
    ),
    (
        "laravel::routing",
        &["binding"],
        "Route model binding lives in `src/binding.rs`. Find a tenant model for a route there, \
         through `TenantModel::ours`.",
    ),
    (
        "laravel::axum",
        &["binding"],
        "Only `src/binding.rs` implements an extractor. Read the rest of a request through \
         `laravel::http` in `src/identify.rs`.",
    ),
];

/// The words of SQL that come before the name of a table.
const BEFORE_A_TABLE: [&str; 6] = ["from", "into", "update", "join", "table", "exists"];

/// The modules that may turn off the tenant guard with `central`.
const CENTRAL: [&str; 4] = ["identify", "impersonation", "registry", "tenant"];

/// The one function of `src/tenant.rs` that enters a scope: Tenantry's own, and the scope of
/// `redhaven-tenant-contract` with it.
const ENTERS_THE_SCOPES: &str = "in_scope";

/// The one function of `src/tenant.rs` that reads Tenantry's own scope.
const READS_THE_SCOPE: &str = "Scope::current";

/// The library of `redhaven-tenantry`.
fn library() -> Library {
    Library {
        folder: "src".to_owned(),
        layers: &LAYERS,
        surfaces: SURFACES.to_vec(),
    }
}

/// The library of the crate, and the crates of `crates/`, whose owners `SURFACES` names.
fn libraries() -> Vec<Library> {
    let crates = crates().into_iter().map(|krate| Library {
        folder: format!("crates/{}/src", krate.folder),
        layers: &[],
        surfaces: Vec::new(),
    });
    std::iter::once(library()).chain(crates).collect()
}

#[test]
fn each_module_uses_only_the_modules_below_it() {
    let broken = shape::layers(&libraries());
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn only_its_owners_use_each_framework_surface() {
    let broken = shape::surfaces(&libraries());
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn clippy_sees_each_file_that_sends_text_as_sql() {
    let mut broken = Vec::new();
    let mut sends = 0;
    for (file, text) in rust_files("") {
        let found = SqlText::read(&text);
        sends += usize::from(found.imported);
        broken.extend(found.hidden().into_iter().map(|line| {
            format!(
                "{file}:{line} sends text as SQL with no bound values, and Clippy doesn't see it: \
                 its ban of `AssertSqlSafe` sees a `use` that names the type, but no call by a \
                 path or through a glob. Bind the values with the query builder or `db::query!`. \
                 If no value can bind, write `use laravel::db::AssertSqlSafe;` and the name \
                 alone. Clippy then says who may."
            )
        }));
    }
    assert!(
        sends > 0,
        "No file has a `use` of `AssertSqlSafe`. If the framework gave the type another name, \
         change it in `SqlText` of tests/architecture.rs and in clippy.toml."
    );

    assert!(broken.is_empty(), "\n{}\n", broken.join("\n"));
}

#[test]
fn sql_text_is_hidden_without_a_use_that_names_it() {
    for (code, hidden) in [
        ("fn f() { q(db::AssertSqlSafe(t)) }", true),
        ("fn f() { t.map(laravel::db::AssertSqlSafe) }", true),
        ("fn f() { db::raw!(db::AssertSqlSafe(t)) }", true),
        ("use laravel::db::*; fn f() { q(AssertSqlSafe(t)) }", true),
        (
            "use laravel::db::*; fn f() { db::raw!(AssertSqlSafe(t)) }",
            true,
        ),
        (
            "use laravel::db::{self, AssertSqlSafe}; fn f() { q(db::AssertSqlSafe(t)) }",
            true,
        ),
        (
            "use laravel::db::{self, AssertSqlSafe}; fn f() { q(AssertSqlSafe(t)) }",
            false,
        ),
        (
            "fn f() { use laravel::db::AssertSqlSafe; db::raw!(AssertSqlSafe(t)) }",
            false,
        ),
        ("fn f() { db::query!(\"select {id}\") }", false),
    ] {
        assert_eq!(!SqlText::read(code).hidden().is_empty(), hidden, "{code}");
    }
}

#[test]
fn src_uses_no_item_that_the_framework_hides() {
    let broken = shape::hidden(&[library()]);
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn only_the_migrator_keeps_the_migrations_of_a_tenant() {
    let mut broken = Vec::new();
    let mut kept = 0;
    let mut named = 0;
    for (module, text) in library().files() {
        let mut strings = Vec::new();
        string_literals(text.parse().expect("a file of src/ lexes"), &mut strings);
        let names_the_table = strings.iter().filter(|(string, _)| {
            let words: Vec<String> = string
                .split(|c: char| c != '_' && !c.is_alphanumeric())
                .filter(|word| !word.is_empty())
                .map(str::to_lowercase)
                .collect();
            words == ["migrations"]
                || words.windows(2).any(|pair| {
                    BEFORE_A_TABLE.contains(&pair[0].as_str()) && pair[1] == "migrations"
                })
        });
        if module != "migrator" {
            broken.extend(names_the_table.map(|(_, line)| {
                format!(
                    "src/{module}.rs:{line} names the `migrations` table. Only `src/migrator.rs` \
                     reads and writes it, so that a tenant's database holds what the framework's \
                     migrator writes. Call `migrator::migrate` or `migrator::pending`, or add \
                     what you need to `src/migrator.rs`."
                )
            }));
            continue;
        }

        named += names_the_table.count();
        let file = syn::parse_file(&text).expect("a file of src/ parses");
        for item in &file.items {
            let Item::Struct(item) = item else {
                continue;
            };
            if item.ident != "TenantMigrations" {
                continue;
            }
            kept += 1;
            for field in &item.fields {
                if !matches!(field.vis, syn::Visibility::Inherited) {
                    broken.push(format!(
                        "src/migrator.rs:{} gives a field of `TenantMigrations` to other \
                         modules. Only `src/migrator.rs` reads the tenant migrations, so that \
                         one module decides which of them run, and in which order. Keep the \
                         field private, and add what you need to `src/migrator.rs`.",
                        field.span().start().line,
                    ));
                }
            }
        }
    }
    assert!(
        kept == 1 && named > 0,
        "src/migrator.rs has {kept} `TenantMigrations` and names the `migrations` table in \
         {named} strings. If the tenant migrations or their table are somewhere else now, read \
         them there in tests/architecture.rs."
    );

    assert!(broken.is_empty(), "\n{}\n", broken.join("\n"));
}

#[test]
fn only_registry_identify_and_impersonation_turn_off_the_guard() {
    let source = library().source();
    let mut broken = Vec::new();
    for (module, paths) in &source.modules {
        if CENTRAL.contains(&module.as_str()) {
            continue;
        }
        for (path, line) in paths {
            let path: Vec<&str> = path.iter().map(String::as_str).collect();
            let central = match path.as_slice() {
                ["crate" | "tenant", "central"] | ["crate", "tenant", "central"] => true,
                ["central"] => module == "lib",
                _ => false,
            };
            if central {
                broken.push(format!(
                    "src/{module}.rs:{line} uses `central`, which turns off the tenant guard for \
                     the work inside it. Only `{}` may. Run tenant work in `run`. Work on the \
                     `tenants` and `domains` tables belongs in `src/registry.rs`.",
                    CENTRAL.join("`, `"),
                ));
            }
        }
    }

    assert!(broken.is_empty(), "\n{}\n", broken.join("\n"));
}

#[test]
fn only_one_function_enters_the_scopes() {
    let mut broken = Vec::new();
    let mut entered = BTreeSet::new();
    for (module, text) in library().files() {
        let mut found = ScopeEntries::default();
        found.visit_file(&syn::parse_file(&text).expect("a file of src/ parses"));
        for (function, entry, line) in found.entries {
            if module == "tenant" && function.as_deref() == Some(ENTERS_THE_SCOPES) {
                entered.insert(entry);
                continue;
            }
            broken.push(format!(
                "src/{module}.rs:{line} {} outside `tenant::{ENTERS_THE_SCOPES}`. Tenantry's \
                 scope and the scope of `redhaven-tenant-contract` hold the same tenant, or central, on \
                 each path, so one function enters both, from one `Scope`. Call \
                 `{ENTERS_THE_SCOPES}` with the `Scope` instead.",
                entry.what(),
            ));
        }
        for (function, name, line) in found.names {
            let at = format!("src/{module}.rs:{line}");
            match name {
                ScopeName::Read
                    if module == "tenant" && function.as_deref() == Some(READS_THE_SCOPE) => {}
                ScopeName::Read => broken.push(format!(
                    "{at} reads `SCOPE` outside `tenant::{READS_THE_SCOPE}`. One function reads \
                     Tenantry's own scope, so this rule can tell each other `SCOPE` from an entry. \
                     Call `{READS_THE_SCOPE}()` instead."
                )),
                ScopeName::Key => broken.push(format!(
                    "{at} names `SCOPE` in another way than `SCOPE.scope` in \
                     `tenant::{ENTERS_THE_SCOPES}` and `SCOPE.try_with` in \
                     `tenant::{READS_THE_SCOPE}`, such as `LocalKey::scope(&SCOPE, ..)`. That \
                     enters Tenantry's scope without the scope of `redhaven-tenant-contract`. Enter a scope \
                     with `{ENTERS_THE_SCOPES}`, and read it with `{READS_THE_SCOPE}()`."
                )),
                ScopeName::Renamed(renamed) => broken.push(format!(
                    "{at} renames: `{renamed}`. Under another name, an entry of a scope hides \
                     from this rule. Write `redhaven_tenant_contract::enter` and `SCOPE` as they are, in \
                     `tenant::{ENTERS_THE_SCOPES}` alone, and delete the rename."
                )),
            }
        }
    }
    assert_eq!(
        entered,
        BTreeSet::from([ScopeEntry::Shared, ScopeEntry::Own]),
        "`tenant::{ENTERS_THE_SCOPES}` doesn't both name `redhaven_tenant_contract::enter` and call \
         `SCOPE.scope`. If another function of src/tenant.rs enters the two scopes now, name it in \
         `ENTERS_THE_SCOPES` of tests/architecture.rs."
    );

    assert!(broken.is_empty(), "\n{}\n", broken.join("\n"));
}

#[test]
fn the_library_has_no_comments() {
    let broken = shape::comments(&libraries());
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn private_items_have_no_docs() {
    let broken = shape::private_docs(&libraries());
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn a_function_that_cargo_mutants_skips_holds_no_logic() {
    let broken = shape::unmutated(&libraries());
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn the_lifecycle_model_names_functions_that_src_has() {
    let broken = Model::read("tests/lifecycle.rs", &library()).names();
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn the_lifecycle_model_has_the_awaits_of_src() {
    let broken = Model::read("tests/lifecycle.rs", &library()).awaits();
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn each_async_call_of_the_lifecycle_model_is_in_it_or_outside_it() {
    let broken = Model::read("tests/lifecycle.rs", &library()).calls();
    assert!(broken.is_empty(), "\n{broken}\n");
}

#[test]
fn no_name_of_a_deployment_starts_another() {
    let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
    let mut names = Vec::new();
    let mut broken = Vec::new();
    for entry in fs::read_dir(tests).expect("tests/ is readable") {
        let path = entry.expect("tests/ is readable").path();
        if path.extension().is_none_or(|extension| extension != "rs") {
            continue;
        }
        let file = format!(
            "tests/{}",
            path.file_name().expect("a file").to_string_lossy()
        );
        let text = fs::read_to_string(&path).expect("a test file is readable");
        let mut found = Deployments::default();
        found.visit_file(&syn::parse_file(&text).expect("a test file parses"));
        for (name, line) in found.0 {
            match name {
                Some(name) => names.push((name, format!("{file}:{line}"))),
                None => broken.push(format!(
                    "{file}:{line} names a `Deployment` with no string literal. Give \
                     `Deployment::new` the name itself, such as `Deployment::new(\"held\")`, so \
                     that tests/architecture.rs can read it."
                )),
            }
        }
    }
    assert!(
        !names.is_empty(),
        "No test file calls `Deployment::new`. If the tests that drop databases by a prefix name \
         it in another way now, read that way here."
    );
    for (name, at) in &names {
        for (other, other_at) in &names {
            if at != other_at && other.starts_with(name.as_str()) {
                broken.push(format!(
                    "{at} names a `Deployment` `{name}`, and {other_at} names one `{other}`, \
                     which starts with it. On a database server, the setup of a test drops each \
                     database whose name starts with its prefix, so the two tests drop each \
                     other's databases now and then. Rename one, so that neither name starts the \
                     other."
                ));
            }
        }
    }

    assert!(broken.is_empty(), "\n{}\n", broken.join("\n"));
}

#[test]
fn each_crate_has_the_lints_of_the_library() {
    let lints = |text: &str| {
        let start = text.find("#![warn(").expect("the lints of the library");
        let end = start + text[start..].find(")]").expect("the end of the lints");
        text[start..end].to_owned()
    };
    let library = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs"))
        .expect("src/lib.rs is readable");
    // `redhaven-tenant-contract` is public, so it is outside crates/, whose crates are internal, and
    // `crates()` doesn't read it. Its own tests hold its other rules.
    let shared = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/contract/src/lib.rs"))
        .expect("contract/src/lib.rs is readable");
    let differ: Vec<_> = crates()
        .into_iter()
        .map(|krate| (format!("crates/{}/src/lib.rs", krate.folder), krate.lib))
        .chain([("contract/src/lib.rs".to_owned(), shared)])
        .filter(|(_, lib)| lints(lib) != lints(&library))
        .map(|(file, _)| file)
        .collect();

    assert!(
        differ.is_empty(),
        "\nThe lints at the top of {} differ from those of src/lib.rs. Give each library crate \
         the same list.\n",
        differ.join(", "),
    );
}

#[test]
fn tenantry_asks_for_the_version_of_redhaven_tenant_contract_in_contract() {
    let quoted = |text: &str| text.split('"').nth(1).map(str::to_owned);
    let root = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("Cargo.toml is readable");
    let asked = root
        .lines()
        .find_map(|line| line.strip_prefix("redhaven-tenant-contract = "))
        .and_then(|requirement| requirement.split_once("version = "))
        .and_then(|(_, version)| quoted(version));
    let shared = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/contract/Cargo.toml"))
        .expect("contract/Cargo.toml is readable");
    let version = shared
        .lines()
        .take_while(|line| !line.starts_with("[dependencies]"))
        .find_map(|line| line.strip_prefix("version = "))
        .and_then(quoted);

    assert!(
        asked.is_some() && asked == version,
        "\n`redhaven-tenant-contract` in [dependencies] of Cargo.toml asks for {asked:?}, and \
         contract/Cargo.toml is {version:?}. Write `redhaven-tenant-contract = {{ version = \"{}\", path = \
         \"contract\" }}`. Tenantry builds against the crate in contract/, so it can use an item of \
         that version. If it asks for an older one, a user whose lock file holds the older version \
         can't build Tenantry.\n",
        version
            .as_deref()
            .unwrap_or("the version of contract/Cargo.toml"),
    );
}

#[test]
fn each_member_outside_crates_and_contract_is_never_published() {
    let root = env!("CARGO_MANIFEST_DIR");
    let manifest = |folder: &str| {
        fs::read_to_string(format!("{root}/{folder}/Cargo.toml"))
            .unwrap_or_else(|_| panic!("{folder}/Cargo.toml is readable"))
    };
    let workspace = manifest(".");
    let members = workspace
        .split_once("\nmembers = [")
        .and_then(|(_, rest)| rest.split_once(']'))
        .map(|(members, _)| members)
        .expect("Cargo.toml lists the members of the workspace");
    let broken: Vec<_> = members
        .split(',')
        .map(|member| member.trim().trim_matches('"'))
        .filter(|member| !member.is_empty() && *member != "contract")
        .filter(|member| !member.starts_with("crates/"))
        .filter(|member| {
            let manifest = manifest(member);
            !manifest.lines().any(|line| line == "publish = false")
        })
        .collect();

    assert!(
        broken.is_empty(),
        "\nThe members {broken:?} can be published. A member of the workspace outside crates/ and \
         contract/ holds tests or tools, and `scripts/publish` would publish it beside \
         `redhaven-tenantry`. Give its `[package]` the line `publish = false`, or move a library \
         crate to crates/.\n",
    );
}

#[test]
fn the_crates_of_crates_keep_the_framework_out() {
    let mut broken = Vec::new();
    for krate in crates() {
        let surface = krate.name.replace('-', "_");
        if !SURFACES.iter().any(|(name, ..)| *name == surface) {
            broken.push(format!(
                "crates/{} has no owner. Add `{surface}` to `SURFACES` in tests/architecture.rs, \
                 with the one module of src/ that uses it.",
                krate.folder,
            ));
        }
        for dependency in krate
            .dependencies
            .iter()
            .filter(|name| name.starts_with("laravel") || name.starts_with("redhaven"))
        {
            broken.push(format!(
                "crates/{}/Cargo.toml depends on `{dependency}`. A crate of crates/ knows nothing \
                 of tenants, of the framework, or of the other crates of Tenantry. Pass it what it needs from src/, or move the \
                 code that needs `{dependency}` to src/.",
                krate.folder,
            ));
        }
    }

    assert!(broken.is_empty(), "\n{}\n", broken.join("\n"));
}

#[test]
fn each_crate_of_crates_says_that_it_is_internal() {
    const INTERNAL: &str = "Internal to redhaven-tenantry, and not for direct use";
    const DOCS: &str = "Internal to `redhaven-tenantry`, and not for direct use";
    const README: [&str; 2] = [
        "is internal to [`redhaven-tenantry`]",
        "Don't add it to your `Cargo.toml`",
    ];
    const WARNING: &str = "This crate is internal to \
        [`redhaven-tenantry`](https://crates.io/crates/redhaven-tenantry). Don't add it to your \
        `Cargo.toml`.";
    let mut broken = Vec::new();
    for krate in crates() {
        let folder = &krate.folder;
        match &krate.readme {
            None => broken.push(format!(
                "crates/{folder} has no README.md. Copy the README.md of another crate of \
                 crates/, with the name and the summary of `{}`.",
                krate.name,
            )),
            Some(readme) => {
                for sentence in README
                    .iter()
                    .filter(|sentence| !readme.contains(**sentence))
                {
                    broken.push(format!(
                        "crates/{folder}/README.md doesn't say \"{sentence}\". Start it, \
                         under its title, with: {WARNING}",
                    ));
                }
            }
        }
        if !krate.description.starts_with(INTERNAL) {
            broken.push(format!(
                "The description in crates/{folder}/Cargo.toml doesn't start with \"{INTERNAL}\". \
                 Start it with that, then a colon and what the crate holds.",
            ));
        }
        let first_paragraph: Vec<_> = krate
            .lib
            .lines()
            .map_while(|line| line.strip_prefix("//!"))
            .take_while(|line| !line.trim().is_empty())
            .map(str::trim)
            .collect();
        if !first_paragraph.join(" ").contains(DOCS) {
            broken.push(format!(
                "The first paragraph of the docs of crates/{folder}/src/lib.rs doesn't say \
                 \"{DOCS}\". Start the `//!` docs with it, and say that an application adds \
                 `redhaven-tenantry`.",
            ));
        }
    }

    assert!(
        broken.is_empty(),
        "\nAn application adds `redhaven-tenantry` alone, so each crate of crates/ says that it is \
         internal, on crates.io and on docs.rs:\n{}\n",
        broken.join("\n"),
    );
}

/// Each Rust file of the repository in `folder` and below, as `tests/common/mod.rs`, with its text.
/// `folder` is empty, or ends in `/`.
fn rust_files(folder: &str) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let root = env!("CARGO_MANIFEST_DIR");
    for entry in fs::read_dir(format!("{root}/{folder}")).expect("a folder is readable") {
        let path = entry.expect("a folder is readable").path();
        let name = path.file_name().expect("a name").to_string_lossy();
        let file = format!("{folder}{name}");
        if path.is_dir() {
            if name != "target" && name != "node_modules" && !name.starts_with('.') {
                files.extend(rust_files(&format!("{file}/")));
            }
        } else if name.ends_with(".rs") {
            let text = fs::read_to_string(&path).expect("a Rust file is readable");
            files.push((file, text));
        }
    }
    files
}

/// A crate of `crates/`.
struct Crate {
    folder: String,
    name: String,
    /// The names in the `[dependencies]` table of its `Cargo.toml`.
    dependencies: Vec<String>,
    /// The `description` of its `Cargo.toml`.
    description: String,
    /// Its `README.md`, if it has one.
    readme: Option<String>,
    lib: String,
}

/// Each crate of `crates/`. Its code is in `src/lib.rs` alone.
fn crates() -> Vec<Crate> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/crates");
    let mut crates = Vec::new();
    for entry in fs::read_dir(root).expect("crates/ is readable") {
        let path = entry.expect("crates/ is readable").path();
        let folder = path
            .file_name()
            .expect("a folder")
            .to_string_lossy()
            .into_owned();
        let manifest = fs::read_to_string(path.join("Cargo.toml"))
            .unwrap_or_else(|_| panic!("crates/{folder}/Cargo.toml is readable"));
        let sources: Vec<_> = fs::read_dir(path.join("src"))
            .unwrap_or_else(|_| panic!("crates/{folder}/src is readable"))
            .map(|entry| entry.expect("a file").file_name())
            .collect();
        assert_eq!(
            sources,
            ["lib.rs"],
            "crates/{folder}/src has more files than lib.rs. The rules of tests/architecture.rs \
             read lib.rs alone. Keep the crate in one file, or teach `crates()` to read the others."
        );
        let lib = fs::read_to_string(path.join("src/lib.rs")).expect("lib.rs is readable");
        let name = manifest
            .lines()
            .find_map(|line| line.strip_prefix("name = \""))
            .and_then(|name| name.strip_suffix('"'))
            .unwrap_or_else(|| panic!("crates/{folder}/Cargo.toml has a name"))
            .to_owned();
        let dependencies = manifest
            .split("\n[")
            .find_map(|table| table.strip_prefix("dependencies]"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once('=').map(|(name, _)| name.trim().to_owned()))
            .collect();
        let description = manifest
            .lines()
            .find_map(|line| line.strip_prefix("description = \""))
            .and_then(|description| description.strip_suffix('"'))
            .unwrap_or_default()
            .to_owned();
        let readme = fs::read_to_string(path.join("README.md")).ok();
        crates.push(Crate {
            folder,
            name,
            dependencies,
            description,
            readme,
            lib,
        });
    }
    crates
}

/// Adds the text of each string in `tokens` to `strings`, with its line. A doc line is a string.
fn string_literals(tokens: TokenStream, strings: &mut Vec<(String, usize)>) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => string_literals(group.stream(), strings),
            TokenTree::Literal(literal) => {
                if let syn::Lit::Str(string) = syn::Lit::new(literal) {
                    strings.push((string.value(), string.span().start().line));
                }
            }
            TokenTree::Ident(_) | TokenTree::Punct(_) => {}
        }
    }
}

/// Where a file names `AssertSqlSafe`, which sends text as SQL.
#[derive(Default)]
struct SqlText {
    /// A `use` names it. Clippy sees that.
    imported: bool,
    /// The line of each name in code and in the tokens of macro calls, and whether it ends a path,
    /// as in `db::AssertSqlSafe`.
    named: Vec<(usize, bool)>,
}

impl SqlText {
    const NAME: &str = "AssertSqlSafe";

    fn read(text: &str) -> Self {
        let mut found = Self::default();
        found.visit_file(&syn::parse_file(text).expect("a file of the repository parses"));
        found
    }

    /// The lines that Clippy doesn't see.
    fn hidden(&self) -> Vec<usize> {
        self.named
            .iter()
            .filter(|(_, by_path)| *by_path || !self.imported)
            .map(|(line, _)| *line)
            .collect()
    }

    fn add_tokens(&mut self, tokens: TokenStream) {
        let mut by_path = false;
        for token in tokens {
            match &token {
                TokenTree::Group(group) => self.add_tokens(group.stream()),
                TokenTree::Ident(name) if name == Self::NAME => {
                    self.named.push((name.span().start().line, by_path));
                }
                _ => {}
            }
            by_path = matches!(&token, TokenTree::Punct(punct) if punct.as_char() == ':');
        }
    }
}

impl<'ast> Visit<'ast> for SqlText {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        let mut paths = expand(&item.tree).into_iter();
        self.imported |= paths.any(|path| path.last().is_some_and(|name| name == Self::NAME));
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        if last(path) == Self::NAME {
            let line = path.span().start().line;
            self.named.push((line, path.segments.len() > 1));
        }
        visit::visit_path(self, path);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        visit::visit_macro(self, mac);
        self.add_tokens(mac.tokens.clone());
    }
}

/// A way of code to enter a scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ScopeEntry {
    /// `redhaven_tenant_contract::enter`, or a glob `use` of `redhaven_tenant_contract`, which brings it in.
    Shared,
    /// `SCOPE.scope` or `SCOPE.sync_scope`: Tenantry's own scope.
    Own,
}

impl ScopeEntry {
    fn what(self) -> &'static str {
        match self {
            Self::Shared => {
                "names `redhaven_tenant_contract::enter`, which enters the scope of `redhaven-tenant-contract`,"
            }
            Self::Own => "calls `SCOPE.scope`, which enters Tenantry's own scope,",
        }
    }
}

/// A name of a scope that hides from `ScopeEntry`.
#[derive(Clone, Debug)]
enum ScopeName {
    /// `SCOPE.try_with` or `SCOPE.with`: a read of Tenantry's own scope.
    Read,
    /// Any other `SCOPE`, such as `LocalKey::scope(&SCOPE, ..)`, which enters it by another name.
    Key,
    /// A `use` or an `extern crate` that renames `redhaven_tenant_contract`, an item of it, or `SCOPE`.
    Renamed(String),
}

/// Each entry of a scope in a file, with the function that it is in and its line. In code, in
/// `use` items, and in the tokens of macro calls.
#[derive(Default)]
struct ScopeEntries {
    /// The function that the visit is in, innermost last. A method is `Type::method`.
    within: Vec<String>,
    /// The type of the `impl` that the visit is in.
    of_type: Option<String>,
    entries: Vec<(Option<String>, ScopeEntry, usize)>,
    names: Vec<(Option<String>, ScopeName, usize)>,
}

impl ScopeEntries {
    fn add(&mut self, entry: ScopeEntry, line: usize) {
        self.entries
            .push((self.within.last().cloned(), entry, line));
    }

    fn name(&mut self, name: ScopeName, line: usize) {
        self.names.push((self.within.last().cloned(), name, line));
    }

    fn add_path(&mut self, segments: &[String], line: usize) {
        let named = segments.windows(2).any(|pair| {
            pair[0] == "redhaven_tenant_contract" && (pair[1] == "enter" || pair[1] == "*")
        });
        if named {
            self.add(ScopeEntry::Shared, line);
        }
        if segments.iter().any(|segment| segment == "SCOPE") {
            self.name(ScopeName::Key, line);
        }
    }

    /// Each rename in `tree`, below the path `prefix`.
    fn renames(&mut self, tree: &UseTree, prefix: &mut Vec<String>, line: usize) {
        match tree {
            UseTree::Path(tree) => {
                prefix.push(tree.ident.to_string());
                self.renames(&tree.tree, prefix, line);
                prefix.pop();
            }
            UseTree::Rename(tree) => {
                let mut path = prefix.clone();
                path.push(tree.ident.to_string());
                if path
                    .iter()
                    .any(|segment| segment == "redhaven_tenant_contract" || segment == "SCOPE")
                {
                    let renamed = format!("{} as {}", path.join("::"), tree.rename);
                    self.name(ScopeName::Renamed(renamed), line);
                }
            }
            UseTree::Group(group) => {
                for tree in &group.items {
                    self.renames(tree, prefix, line);
                }
            }
            UseTree::Name(_) | UseTree::Glob(_) => {}
        }
    }

    fn add_tokens(&mut self, tokens: TokenStream) {
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        for (at, token) in tokens.iter().enumerate() {
            let next = |offset: usize| tokens.get(at + offset);
            match token {
                TokenTree::Group(group) => self.add_tokens(group.stream()),
                TokenTree::Ident(first) if first == "redhaven_tenant_contract" => {
                    if let (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b))) =
                        (next(1), next(2))
                        && a.as_char() == ':'
                        && b.as_char() == ':'
                        && let Some(TokenTree::Ident(name)) = next(3)
                        && name == "enter"
                    {
                        self.add(ScopeEntry::Shared, first.span().start().line);
                    }
                }
                TokenTree::Ident(first) if first == "SCOPE" => {
                    let line = first.span().start().line;
                    let method = match (next(1), next(2)) {
                        (Some(TokenTree::Punct(dot)), Some(TokenTree::Ident(method)))
                            if dot.as_char() == '.' =>
                        {
                            method.to_string()
                        }
                        _ => String::new(),
                    };
                    match method.as_str() {
                        "scope" | "sync_scope" => self.add(ScopeEntry::Own, line),
                        "try_with" | "with" => self.name(ScopeName::Read, line),
                        _ => self.name(ScopeName::Key, line),
                    }
                }
                _ => {}
            }
        }
    }
}

impl Visit<'_> for ScopeEntries {
    fn visit_item_fn(&mut self, item: &syn::ItemFn) {
        self.within.push(item.sig.ident.to_string());
        visit::visit_item_fn(self, item);
        self.within.pop();
    }

    fn visit_item_impl(&mut self, item: &syn::ItemImpl) {
        let of_type = match &*item.self_ty {
            syn::Type::Path(path) => Some(last(&path.path)),
            _ => None,
        };
        let outer = std::mem::replace(&mut self.of_type, of_type);
        visit::visit_item_impl(self, item);
        self.of_type = outer;
    }

    fn visit_impl_item_fn(&mut self, item: &syn::ImplItemFn) {
        let name = match &self.of_type {
            Some(of_type) => format!("{of_type}::{}", item.sig.ident),
            None => item.sig.ident.to_string(),
        };
        self.within.push(name);
        visit::visit_impl_item_fn(self, item);
        self.within.pop();
    }

    fn visit_item_use(&mut self, item: &syn::ItemUse) {
        let line = item.span().start().line;
        for path in expand(&item.tree) {
            self.add_path(&path, line);
        }
        self.renames(&item.tree, &mut Vec::new(), line);
    }

    fn visit_item_extern_crate(&mut self, item: &syn::ItemExternCrate) {
        if let Some((_, rename)) = &item.rename
            && item.ident == "redhaven_tenant_contract"
        {
            let renamed = format!("{} as {rename}", item.ident);
            self.name(ScopeName::Renamed(renamed), item.span().start().line);
        }
    }

    fn visit_path(&mut self, path: &syn::Path) {
        let segments: Vec<String> = path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect();
        self.add_path(&segments, path.span().start().line);
        visit::visit_path(self, path);
    }

    fn visit_expr_method_call(&mut self, call: &syn::ExprMethodCall) {
        let on_the_key =
            matches!(&*call.receiver, syn::Expr::Path(receiver) if receiver.path.is_ident("SCOPE"));
        if !on_the_key {
            visit::visit_expr_method_call(self, call);
            return;
        }
        let line = call.method.span().start().line;
        match call.method.to_string().as_str() {
            "scope" | "sync_scope" => self.add(ScopeEntry::Own, line),
            "try_with" | "with" => self.name(ScopeName::Read, line),
            _ => self.name(ScopeName::Key, line),
        }
        for argument in &call.args {
            self.visit_expr(argument);
        }
    }

    fn visit_macro(&mut self, mac: &syn::Macro) {
        visit::visit_macro(self, mac);
        let declares_the_key = self.within.is_empty() && last(&mac.path) == "task_local";
        if !declares_the_key {
            self.add_tokens(mac.tokens.clone());
        }
    }
}

/// The name of each `Deployment::new` of a test file, with its line. `None` for a name that isn't a
/// string literal.
#[derive(Default)]
struct Deployments(Vec<(Option<String>, usize)>);

impl Visit<'_> for Deployments {
    fn visit_expr_call(&mut self, call: &syn::ExprCall) {
        if let syn::Expr::Path(callee) = &*call.func {
            let segments: Vec<String> = callee
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect();
            if segments.ends_with(&["Deployment".to_owned(), "new".to_owned()]) {
                let name = match call.args.first() {
                    Some(syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(name),
                        ..
                    })) => Some(name.value()),
                    _ => None,
                };
                self.0.push((name, call.span().start().line));
            }
        }
        visit::visit_expr_call(self, call);
    }
}
