# Contributing

Each rule of this crate is a check, and each failure names its fix. [`AGENTS.md`](AGENTS.md) lists the checks. It is for people as much as for agents, so read it first.

## Set up

- Rust 1.99 or later. `rust-version` in `Cargo.toml` names it.
- `cargo install cargo-nextest cargo-mutants cargo-semver-checks`. `scripts/mutants-in-diff` needs the first two, and `scripts/semver` needs the third.
- Docker, to run the tests on a database server.

## Before you push

1. Run `scripts/check`. It runs what CI runs on SQLite.
2. If your change reaches a database, run the tests on each server too. Start them as CI does:

   ```sh
   docker run -d --rm --name tenantry-pg -e POSTGRES_PASSWORD=secret -e POSTGRES_DB=tenantry -p 5432:5432 postgres:17
   docker run -d --rm --name tenantry-mysql -e MYSQL_ROOT_PASSWORD=secret -e MYSQL_DATABASE=tenantry -p 3306:3306 mysql:8.4
   docker run -d --rm --name tenantry-mysql-newest -e MYSQL_ROOT_PASSWORD=secret -e MYSQL_DATABASE=tenantry -p 3308:3306 mysql:26.10
   docker run -d --rm --name tenantry-mariadb -e MARIADB_ROOT_PASSWORD=secret -e MARIADB_DATABASE=tenantry -p 3307:3306 mariadb:11.7
   ```

   MariaDB 11.6.2 and later need `SET GLOBAL innodb_snapshot_isolation = OFF` once it starts. The section "Tenantry's own tests" of the [README](README.md#tenantrys-own-tests) gives the URL for each server.
3. Run `scripts/mutants-in-diff --last`. A missed mutant is a changed line that no test checks. Add a test that fails for it. If a line runs only on a server, run the script on that server first, with `TENANTRY_TEST_DATABASE` set.

## When a check fails

Read its message. It says what is wrong and how to fix it. Fix the code, not the check.

If you think a check is wrong, change it in a pull request of its own, and say why. A check is a rule of the crate, so its owner reviews the change.

## Pull requests

Branch from `main`, and open the pull request against `main`. A pull request merges when:

- The owner in [`.github/CODEOWNERS`](.github/CODEOWNERS) approves it. The owner's own pull request needs no approval.
- The `rules` job of CI warns on each file that holds rules. `.github/CODEOWNERS` names those files by their path.
- Each CI job passes: `tests`, `showcase`, `semver`, `rules`, and `mutants (0)` to `mutants (3)`. CI runs the tests on SQLite, PostgreSQL, MySQL, and MariaDB.
- Each review conversation is resolved.

A push after an approval cancels the approval.

Two rulesets of GitHub enforce these. `Checks` asks for the jobs `passed`, which needs each other job, and `age`. Nobody can bypass it. `Owner` asks for the approval. A pull request that changes only versions of other people's packages, or of Rust, needs no approval when each new version is at least 3 days old. A breaking version of a crate needs one when our public API has its types. The daily run's move to a new `laravel-rust` needs none either, and its merge publishes the new versions of our crates. Both can also hold a repair of our code that Claude made, and need no approval when no test is gone or silenced, and no file that `.github/CODEOWNERS` lists by its path changes. `age` checks this.

A break of the public API needs a new minor version in `Cargo.toml`. The `semver` job fails until it has one.

## The leak oracle

`tests/oracle/` runs random work of four tenants and fixed raw SQL, with tenant tables and with a database for each tenant. After each step, it checks that the step touched only the rows of its own tenant, or that Tenantry stopped it. `cargo test` runs it with a fixed seed, so each run is the same. To run it with another seed and more steps:

```sh
TENANTRY_ORACLE_SEED=7 TENANTRY_ORACLE_STEPS=1000 cargo test --test oracle
```

A failure prints the seed, the steps, and the smallest step that still fails. `OPEN` in `tests/oracle/known.rs` lists the open findings, whose forms the oracle leaves out. A fix removes its entry, and the oracle checks those forms from then on.

## The maintenance

[redhaven-maintenance](https://github.com/redhaven-oss/redhaven-maintenance) looks after this repository. Its daily run opens the pull requests that move the crate to a new `laravel-rust`, and tests it with the framework's next release. Renovate opens the ones for other crates, for Actions, and for Rust. When one breaks our code, the daily run lets Claude repair it there.

`.github/shared.sha256` names the files that are the same in each Red Haven repository. `scripts/check` fails when one of them changes here. Change it in `shared/` of redhaven-maintenance, which then opens a pull request here.

`rust-toolchain.toml` names the version of Rust that CI uses, and `rustup` installs it on the first run of `cargo`.

## Agents

Claude Code reads [`CLAUDE.md`](CLAUDE.md), which loads `AGENTS.md`. A hook in `.claude/settings.json` runs `scripts/check` before the agent stops. Other agents read `AGENTS.md`.

An agent works with your account. So its pull requests are yours, and you answer for them in review.

## Releases

A pull request releases when it raises the version in `Cargo.toml` and merges. On that push to `main`, `.github/workflows/release.yml` checks the crates and publishes the crates to crates.io, with `scripts/publish`, each before the crates that depend on it. It leaves out each crate whose version crates.io has: `redhaven-tenant-contract` in `contract/`, which keeps a version of its own, and each crate that a run before it uploaded. So a release that stops half way finishes when the job runs again. Then it tags the commit: `v0.2.0` for the crates, and `contract-v1.0.2` for the contract. It writes the GitHub release of each tag too, with `scripts/tag-release`, so no one writes one by hand.
