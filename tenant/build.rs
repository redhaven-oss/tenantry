//! Does nothing. Cargo takes `links` in `Cargo.toml` only from a package with a build script, and
//! `links` keeps the crate to one copy in a build. Delete neither.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
}
