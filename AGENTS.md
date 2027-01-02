# redhaven-tenantry

Run `scripts/check` before you finish a change. It runs what CI runs on SQLite. CI also runs the tests on PostgreSQL, MySQL, and MariaDB. To run them on one of those, set `TENANTRY_TEST_DATABASE` to its URL, as `.github/workflows/tests.yml` does.

## Rules are checks

Each rule of this crate is a check, and each failure names its fix:

- `clippy.toml`: the functions and types that the crate replaces, such as a spawn that loses the tenant.
- The top of `src/lib.rs`: the lints for the library alone.
- `crates/`: code that needs nothing of tenants or of the framework, so the compiler keeps them out. `crates/guard` is the SQL check, `crates/host` the hosts of requests, and `crates/database-url` the URLs of tenant databases, and `crates/macros` the attributes of tenant models and `tenant_migrations!`. One module of `src/` is the way in to each, and `src/migrator.rs` is the way in to `tenant_migrations!`.
- `tests/architecture.rs`: which module uses which, and which modules use each framework surface and each crate of `crates/`. The library crates have no `//` comments, and no doc lines on items that aren't `pub`. Each crate of `crates/` says in its README, its description, and its docs that it is internal. The rules that the Red Haven repositories share are in `tests/architecture/`, and a test here calls each one.
- `contract/`: the crate `redhaven-tenant-contract`, with rules of its own. The section below lists them.
- `readme/`: the Rust examples of `README.md`, compiled and run. It is never published. `readme/tests/examples.rs` fails when a Rust example of a README isn't code of `readme/` too, token for token. Change both together. An example that doesn't compile or fails a lint there is wrong, so correct it in the README. Give it real code around it, and never an `allow`.
- `tests/lifecycle.rs`: a Stateright model of one tenant's create, work, migrate, down, up, and delete in two processes, with a crash at any step. Its `AWAITS` lists the `.await`s of each function that it models, and `tests/architecture.rs` fails when src/ differs. Then change the model's steps first, and `AWAITS` after them.
- `.github/shared.sha256`: the files that the Red Haven repositories share. Never change one here. Change it in `shared/` of redhaven-oss/redhaven-maintenance. `scripts/shared-files` fails when one changed.
- `scripts/semver`: CI compares the public API of each crate with its version on crates.io. A break needs a new minor version in `Cargo.toml`. A break of `redhaven-tenant-contract` always fails: it has no 2.0. A new version in `Cargo.toml` on main publishes the crates, from `.github/workflows/release.yml` and `scripts/publish`, which leaves out each crate whose version crates.io has. Then the run tags the commit, such as `v0.2.0`, and writes the GitHub release of the tag with `scripts/tag-release`. No one does either by hand.
- `scripts/mutants-in-diff`: CI runs it on each pull request, on each database. A missed mutant is a changed line that no test checks. cargo-mutants makes no mutant in a function named `new` or in an `impl Default`, so `tests/architecture.rs` fails when one holds logic. Run `scripts/mutants-in-diff --last` to see them on SQLite before you push.
- `.github/workflows/evidence.yml`: sets the status `evidence` on a pull request, but not on one of a bot or from a fork. The status is pending until the pull request holds evidence for its last commit. It blocks no merge. Commit and push first, then use `npx --yes github:redhaven-oss/evidence-kit`:
  - For a bug fix, `regress --claim "..." --tests tests/<name>.rs --test-cmd "cargo test --test <name> # {files}"` shows that the test fails on `main` and passes here. Without `# {files}`, Cargo takes the path for the name of a test, and runs none.
  - For another change that a command can show, use `run --kind cli --claim "..." --expect-output "..." -- <command>`.
  - When CI's checks already show all of it, use `none --reason "..."`.
  - `post --pr <number>` posts it and sets the status. When it warns that it couldn't set the status, run `gh api repos/redhaven-oss/tenantry/actions/workflows/evidence.yml/dispatches -f ref=main -f 'inputs[pr]=<number>'`. After a push, record what changed and post again.

When a review corrects the same mistake twice, add a check instead of a line in this file. Take the first that fits: a type that makes the mistake impossible, a `clippy.toml` entry, a lint, a rule in `tests/architecture.rs`, a behaviour test. Write its message for the next agent, and name the fix in it.

## redhaven-tenant-contract

`contract/` holds `redhaven-tenant-contract`: the agreement between a tenancy package and the packages that hold tenant data, so that neither depends on the other. It is public, while each crate of `crates/` is internal. It has a version of its own, and Tenantry depends on it like any other package. Its own tests in `contract/tests/` hold its three rules:

1. One copy in a build. Two copies would each hold their own scope, and a package with tenant data would read `Outside` while Tenantry writes a tenant. `links` and `build.rs` make Cargo refuse a second copy. Delete neither, and never change the `links` value. `contract/tests/manifest.rs` checks both.
2. 1.x forever, since a 2.0 would be a second copy. `PUBLIC_API` in `contract/tests/architecture.rs` is the whole public API. It names no type of another crate, has no public field and no error type, and each public enum is `#[non_exhaustive]`. An item joins only when both sides need it, with a new minor version. A new ability of a tenancy package is a private field of `Tenancy`, set with a `const fn`, as `contract/tests/tenancy.rs` shows. `scripts/semver` fails on each break.
3. `tokio` with `rt` alone, and `inventory`: no other dependency, as `contract/tests/manifest.rs` checks.

A change to `contract/` needs a new version, in `contract/Cargo.toml` and in the requirement of the root `Cargo.toml`. A release leaves out a version that crates.io has, so `scripts/semver` fails when the files differ from it, and `tests/architecture.rs` fails when the two versions differ.

A value that a crate submits with `tenancy!` or `tenant_table!` is in each binary that links it. So each case of `tenancy()` and `tenant_tables()` is a test binary of its own in `contract/tests/`. Its library has the lints of `src/lib.rs`, no `//` comments, and no doc lines on items that aren't `pub`. Clippy reads the nearest `clippy.toml`, so `contract/clippy.toml` holds its bans, and those of the root don't hold there. Its words are a tenant, central, outside, a tenancy package, a scope, and a tenant table.

## Docs

Write doc comments like the ones around them: short sentences, one fact each, in the crate's own words: tenant, central, tenant table, resolver.

## Pull requests and releases

The maintainer gives an agent that works at their request this standing permission, for its own pull requests:

- Commit, push, and open the pull request without asking, when the work is ready and you know of no unresolved blocker.
- Merge it without asking, when each check passes, it has no conflict, and each review comment has an answer. Then go on with the next part of the task.
- Release without asking, on the same terms, also when the merge itself publishes.

Ask the maintainer first about new spending, a deletion of data, the disclosure of a security problem, or the direction of the product. A pull request of another person is theirs to decide. The pull requests of the maintenance bot and of Renovate are the maintainer's alone: never approve or merge one. What they say in a task wins over this section.
