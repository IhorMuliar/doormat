---
type: Finding
title: The global rustc-wrapper cache returns stale C-backed crates, so the workspace builds without it, and SQLite keeps its JSON functions
description: kache, the rustc-wrapper set in ~/.cargo/config.toml, leaves LIBSQLITE3_FLAGS, MACOSX_DEPLOYMENT_TARGET and the C archives bundled by libsqlite3-sys and aws-lc-sys out of its cache key, so after the SQLite flags changed it kept serving a libsqlite3-sys built with the old ones (release binaries failed the schema migration with "no such function: json_extract" while debug tests passed, cargo clean -p did not help, and its read-only .rmeta files broke clippy); the workspace's .cargo/config.toml therefore sets rustc-wrapper = "" and keeps SQLite's JSON functions, which the migrations use, and a change to SQLite's compile-time options is checked against the migrations and the full suite run on the merged tree with release binaries.
tags: [build, cargo, kache, sqlite, libsqlite3-sys, migrations, testing]
status: stable
generated: { by: claude-code/opus, at: "2026-11-24T20:40:00+02:00" }
sources:
  - id: observed
    resource: "Build and test runs on 2026-11-24 after the branch that trimmed SQLite (SQLITE_OMIT_JSON added) was merged with the branch whose schema migration uses json_extract and json_valid, observed directly"
  - id: config
    resource: .cargo/config.toml
    title: The workspace's build settings (LIBSQLITE3_FLAGS and [build] rustc-wrapper)
  - id: jsoncommit
    resource: "commit 761bd25"
    title: "Build: keep SQLite's JSON functions, which the schema migrations use"
  - id: wrappercommit
    resource: "commit 5a0870f"
    title: "Build: no compiler cache for this workspace, it returned a stale SQLite"
  - id: schema
    resource: crates/doormat-store/src/schema.rs
    title: The schema migrations (version 11 fills outbox.message_ref with json_extract where json_valid)
  - id: buildcore
    resource: apps/mac/build-core.sh
    title: The Mac library build and its note on kache and MACOSX_DEPLOYMENT_TARGET
  - id: flow
    resource: apps/mac/test-flow.sh
    title: The end-to-end check, which runs the release CLI (target/core/release/doormat)
---

# The global rustc-wrapper cache returns stale C-backed crates

## What happened

The owner's `~/.cargo/config.toml` sets `rustc-wrapper = "kache"` for
every Rust build on the Mac. kache's cache key does not include
`LIBSQLITE3_FLAGS`, `MACOSX_DEPLOYMENT_TARGET`, or the C archives that
`libsqlite3-sys` and `aws-lc-sys` bundle into their rlibs.[^observed][^buildcore]

The workspace first added `SQLITE_OMIT_JSON` to `LIBSQLITE3_FLAGS` to make
the bundled SQLite smaller, then removed it again. After that, kache kept
handing back a `libsqlite3-sys` built with the old flags:[^observed]

- Release binaries failed at the schema migration with
  `no such function: json_extract`, while the debug tests passed.
- `cargo clean -p libsqlite3-sys` did not help, because the wrapper served
  the stale rlib again.
- kache left read-only `.rmeta` files in `target/`, so clippy failed with
  `output file ... is not writeable`.

The same blind spot had already given the Mac library C objects built for
the SDK's macOS instead of `MACOSX_DEPLOYMENT_TARGET`. Back then,
`build-core.sh` turned the wrapper off for that one build.[^buildcore]

## What the workspace does

- `.cargo/config.toml` sets `[build] rustc-wrapper = ""`, so no build of
  the workspace goes through kache: not the CLI, not the tests, not the Mac
  library. Cargo's own fingerprints still keep repeat builds
  incremental.[^config][^wrappercommit]
- `LIBSQLITE3_FLAGS` still drops FTS3, R*Tree, STAT4, SOUNDEX, column
  metadata and loadable extensions, but it keeps the JSON functions. The
  schema migrations use `json_extract` and `json_valid` (version 11 fills
  `outbox.message_ref` from the unsubscribe payloads).[^config][^jsoncommit][^schema]
- If a stale crate is suspected anyway, delete that crate's artefacts
  under `target/` and build again without the wrapper.

## Lessons

- A SQLite compile-time omission is checked against every SQL statement
  the migrations and the store run, not only against the features Doormat
  uses directly.[^schema]
- Two branches that each passed alone broke together: one trimmed SQLite,
  the other added a migration that uses JSON. So the full suite runs on the
  merged tree, with release binaries as well as debug ones.
  `apps/mac/test-flow.sh` runs the release CLI, and the migration failure
  showed up only there.[^flow][^observed]

[^observed]: Build and test runs on 2026-11-24 after the SQLite-trimming and migration branches were merged
[^config]: The workspace's build settings
[^jsoncommit]: Build: keep SQLite's JSON functions, which the schema migrations use
[^wrappercommit]: Build: no compiler cache for this workspace, it returned a stale SQLite
[^schema]: The schema migrations
[^buildcore]: The Mac library build and its note on kache and MACOSX_DEPLOYMENT_TARGET
[^flow]: The end-to-end check, which runs the release CLI
