//! The library is the re-export of `redhaven-tenant-contract`, and nothing else.
//!
//! cargo-semver-checks doesn't see an item that a crate re-exports from another crate, so
//! `scripts/semver` can't check this crate. This rule does: with each item of the contract
//! re-exported, and none of its own, the API of this crate is the API of the contract, which
//! `scripts/semver` checks.

use std::fs;

use syn::{Item, UseTree, Visibility};

#[test]
fn the_library_only_re_exports_the_contract() {
    let text = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs"))
        .expect("tenant/src/lib.rs is readable");
    let file = syn::parse_file(&text).expect("tenant/src/lib.rs parses");
    let glob = |item: &Item| {
        matches!(item, Item::Use(used)
            if matches!(used.vis, Visibility::Public(_))
                && used.attrs.is_empty()
                && matches!(&used.tree, UseTree::Path(path)
                    if path.ident == "redhaven_tenant_contract"
                        && matches!(*path.tree, UseTree::Glob(_))))
    };

    assert!(
        file.items.len() == 1 && file.items.iter().all(glob),
        "\ntenant/src/lib.rs holds more than `pub use redhaven_tenant_contract::*;`. \
         `redhaven-tenant` is the old name of the contract, and adds nothing to it. Put a new \
         item in contract/src/, which re-exports it here.\n",
    );
}
