//! The old name of [`redhaven-tenant-contract`](https://crates.io/crates/redhaven-tenant-contract).
//!
//! This crate re-exports that crate, and adds nothing. So a program that has both names has one
//! copy of the scope. Depend on `redhaven-tenant-contract` in place of this crate.

#![warn(
    missing_docs,
    unreachable_pub,
    clippy::allow_attributes,
    clippy::dbg_macro,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::let_underscore_must_use,
    clippy::panic,
    clippy::print_stderr,
    clippy::print_stdout,
    clippy::todo,
    clippy::unimplemented,
    clippy::unwrap_used
)]

pub use redhaven_tenant_contract::*;
