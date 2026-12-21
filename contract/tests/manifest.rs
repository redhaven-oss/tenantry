//! Rules for `Cargo.toml`. Each failure says how to fix it.

use std::fs;
use std::path::Path;

/// The `links` value of every release. Cargo builds one package of each `links` value.
const LINKS: &str = "redhaven_tenant";

/// The only dependencies of the library, with why each one is there.
const DEPENDENCIES: [(&str, &str); 2] = [
    (
        "inventory",
        "the tenancy and the tenant tables that crates submit at link time",
    ),
    ("tokio", "the task-local that holds the scope"),
];

/// The only features of Tokio that the library turns on. `rt` holds the task-local.
const TOKIO_FEATURES: [&str; 1] = ["rt"];

fn manifest() -> toml::Table {
    let text = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("Cargo.toml is readable");
    text.parse().expect("Cargo.toml parses")
}

#[test]
fn links_keeps_the_crate_to_one_copy_in_a_build() {
    let manifest = manifest();
    let package = manifest
        .get("package")
        .and_then(toml::Value::as_table)
        .expect("[package] in Cargo.toml");
    let build_script = Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs");
    let mut broken = Vec::new();
    if package.get("links").and_then(toml::Value::as_str) != Some(LINKS) {
        broken.push(format!(
            "`links` of [package] in contract/Cargo.toml isn't \"{LINKS}\". Put back `links = \
             \"{LINKS}\"`. Never change the value: a release with another value could share a \
             build with one with this value."
        ));
    }
    if !build_script.is_file()
        || package.get("build").and_then(toml::Value::as_str) != Some("build.rs")
    {
        broken.push(
            "The build script is gone. Cargo takes `links` only from a package with a build \
             script. Put back contract/build.rs with an empty `main`, and `build = \"build.rs\"` in \
             [package]."
                .to_owned(),
        );
    }

    assert!(
        broken.is_empty(),
        "\n{}\nTwo copies of this crate in one build would each hold their own scope. The tenancy \
         package would write one, a package with tenant data would read `Outside` from the other, \
         and every tenant would share one partition with no error. Cargo builds one package of \
         each `links` value, and fails on a second.\n",
        broken.join("\n"),
    );
}

#[test]
fn the_crate_is_1_x() {
    assert_eq!(
        env!("CARGO_PKG_VERSION_MAJOR"),
        "1",
        "\nThe version in contract/Cargo.toml isn't 1.x. This crate has no other major version. A \
         2.0 would be a second copy in a build, which `links` makes Cargo refuse, so no program \
         could use a package on 1.x beside a package on 2.0. Keep the version at 1.x, and add to the \
         public API instead of changing it.\n",
    );
}

#[test]
fn the_library_depends_on_tokio_and_inventory_alone() {
    let manifest = manifest();
    let mut broken = Vec::new();
    let dependencies = manifest
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .expect("[dependencies] in Cargo.toml");
    for name in dependencies.keys() {
        if !DEPENDENCIES.iter().any(|(known, _)| known == name) {
            broken.push(format!(
                "[dependencies] of contract/Cargo.toml has `{name}`. The library depends on {} \
                 alone. Both callers and every program that runs them build each dependency of \
                 this crate, and a framework here would tie the agreement to it. Remove `{name}`, \
                 and write what it does with std.",
                list(),
            ));
        }
    }
    for table in ["build-dependencies", "target"] {
        if manifest.contains_key(table) {
            broken.push(format!(
                "contract/Cargo.toml has [{table}]. The library depends on {} alone, on every \
                 target, and the build script on nothing. Remove [{table}].",
                list(),
            ));
        }
    }
    let tokio = dependencies.get("tokio").and_then(toml::Value::as_table);
    let default_features = tokio
        .and_then(|tokio| tokio.get("default-features"))
        .and_then(toml::Value::as_bool);
    let features: Option<Vec<_>> = tokio
        .and_then(|tokio| tokio.get("features"))
        .and_then(toml::Value::as_array)
        .map(|features| features.iter().filter_map(toml::Value::as_str).collect());
    if default_features != Some(false) || features.as_deref() != Some(&TOKIO_FEATURES[..]) {
        broken.push(format!(
            "Tokio in [dependencies] of contract/Cargo.toml isn't `{{ version = \"1\", \
             default-features = false, features = {TOKIO_FEATURES:?} }}`. The library needs the \
             task-local alone, and each feature here is built in every program that uses the \
             crate. Put a feature that only the tests use in [dev-dependencies].",
        ));
    }

    assert!(broken.is_empty(), "\n{}\n", broken.join("\n"));
}

fn list() -> String {
    DEPENDENCIES
        .iter()
        .map(|(name, why)| format!("`{name}`, for {why}"))
        .collect::<Vec<_>>()
        .join(", and ")
}
