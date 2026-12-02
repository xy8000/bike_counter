# 193 — The sixteen "unused dependencies" in the release build are all used

Status: open PR #94 on `chore/unused-dependencies`, fixes #93; not merged.

## Context

The v0.0.13 release build log carries a block that reads like a dependency
audit gone wrong: `cargo build --release --locked` inside `backend/Dockerfile`
prints sixteen `unused dependency` warnings for crates that are compiled into
the binary. The starting hypothesis was that every reference sits in a
`#[cfg(test)]` module, so the crates belong in `[dev-dependencies]`.

Verbatim, from the release log (one line per crate, locations elided):

```
warning: unused dependency `arrow`
warning: unused dependency `chrono-tz`
warning: unused dependency `cron`
warning: unused dependency `csv`
warning: unused dependency `futures`
warning: unused dependency `include_dir`
warning: unused dependency `parquet`
warning: unused dependency `r2d2_postgres`
warning: unused dependency `refinery`
warning: unused dependency `rust-s3`
warning: unused dependency `tar`
warning: unused dependency `tower-http`
warning: unused dependency `tracing-subscriber`
warning: unused dependency `ureq`
warning: unused dependency `utoipa-swagger-ui`
warning: unused dependency `zip`
warning: `bike_counter` (manifest) generated 16 warnings
```

## What actually happens

The block is **not** produced by the build of the application. It is produced by
the dependency-cache warm-up stage, which compiles a placeholder crate:

```dockerfile
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release --locked
```

Cargo 1.100 evaluates its `unused_dependencies` manifest lint on that stub. The
stub references nothing, so the lint fires — for the sixteen dependencies whose
last reference lives in the real `src/`. Reproduced exactly, on a scratch copy
of the manifest plus a `fn main() {}` source:

```
warning: `bike_counter` (manifest) generated 16 warnings
```

The same list, no more and no less. Building the real tree emits nothing:

```
$ touch src/main.rs && cargo build --release --locked 2>&1 | grep -E "unused (crate )?dependenc"
$ echo $?
1        # no matches
```

The only build warning on the real tree is the pre-existing
`toml` semver-metadata note (`version requirement 1.2.3+spec-1.1.0 … includes
semver metadata which will be ignored`), unrelated to this plan.

## Per-crate classification

`grep -rn "<crate>::" backend/src`, then each hit placed in or out of a
`#[cfg(test)]` module by hand. "Refs" counts references outside test modules.

| Crate | Dependency | Refs outside `cfg(test)` | First evidence (`backend/src/…`) | Verdict | Action |
| --- | --- | --- | --- | --- | --- |
| `arrow` | `arrow` | 4 | `adapter/driven/opendata_file_generator.rs:13` | used by the binary | keep |
| `chrono_tz` | `chrono-tz` | 16 | `core/domain/counting_stations/counting_station.rs:2` | used by the binary | keep |
| `cron` | `cron` | 11 | `core/domain/configuration/configuration.rs:105` | used by the binary | keep |
| `csv` | `csv` | 6 | `adapter/driven/opendata_file_generator.rs:80`, `adapter/driven/bonn_opendata/parsing.rs:232` | used by the binary | keep |
| `futures` | `futures` | 3 | `core/domain/assets/asset_storage_port.rs:16`, `adapter/driven/s3_asset_storage.rs:28` | used by the binary | keep |
| `include_dir` | `include_dir` | 1 | `main.rs:5` (`include_dir!` at `main.rs:62`) | used by the binary | keep |
| `parquet` | `parquet` | 3 | `adapter/driven/opendata_file_generator.rs:16` | used by the binary | keep |
| `r2d2_postgres` | `r2d2_postgres` | 1 | `adapter/driven/postgres/pool.rs:18` | used by the binary | keep |
| `refinery` | `refinery` | 1 | `adapter/driven/postgres/pool.rs:19` | used by the binary | keep |
| `s3` | `rust-s3` | 4 | `adapter/driven/s3_asset_storage.rs:29` | used by the binary, under the lib name `s3` | keep |
| `tar` | `tar` | 1 | `adapter/driven/tiles_init/mod.rs:33` | used by the binary | keep |
| `tower_http` | `tower-http` | 4 | `adapter/driving/rest/mod.rs:48` | used by the binary | keep |
| `tracing_subscriber` | `tracing-subscriber` | 5 | `main.rs:103` | used by the binary | keep |
| `ureq` | `ureq` | 25 | `adapter/driven/http.rs:78` | used by the binary | keep |
| `utoipa_swagger_ui` | `utoipa-swagger-ui` | 1 | `adapter/driving/rest/mod.rs:53` | used by the binary | keep |
| `zip` | `zip` | 1 | `adapter/driven/muenster_github/adapter.rs:389` | used by the binary | keep |

No crate is test-only, feature-gated or dead; the build has no features to
gate on (`grep -rn "cfg(feature" backend/src` is empty). `rust-s3` is the one
name mismatch: the manifest key is `rust-s3`, the lib is `s3`, and the code
says `use s3::…` — a name-level "is `rust_s3` referenced?" check finds nothing,
which is why it lands in the same list.

## Why nothing moved

Moving the sixteen to `[dev-dependencies]` (and keeping them in `[dependencies]`
would defeat the point) breaks the release build. Removing all sixteen from a
scratch copy of the manifest and building fails with **88** resolution errors
that name every one of them:

```
error[E0432]: unresolved import `include_dir`
error[E0433]: cannot find module or crate `s3` in this scope
error[E0432]: unresolved import `tar`
error[E0432]: unresolved import `chrono_tz`
error[E0433]: cannot find module or crate `arrow` in this scope
...
```

Counts per crate (`unresolved import` + `cannot find module or crate`):
`ureq` 26, `chrono_tz` 16, `cron` 11, `csv` 6, `tracing_subscriber` 5,
`s3` 4, `tower_http` 4, `arrow` 3, `futures` 3, `parquet` 3,
`include_dir` 1, `r2d2_postgres` 1, `refinery` 1, `tar` 1,
`utoipa_swagger_ui` 1, `zip` 1 (plus one `migrations` for the removed module
tree, an artefact of the scratch copy).

## The change

`backend/Dockerfile` keeps the warm-up (it is what makes the layer cacheable)
but stops it from writing its own, meaningless lint output into the release
log. The stage now captures its output and prints it only when the warm-up
itself fails:

```dockerfile
RUN mkdir src \
    && echo 'fn main() {}' > src/main.rs \
    && { cargo build --release --locked >/tmp/deps-warmup.log 2>&1 \
         || { cat /tmp/deps-warmup.log; exit 1; }; } \
    && rm -rf src /tmp/deps-warmup.log
```

The comment above the stage records why. The real build below is untouched and
still prints its warnings normally.

## Before / after

Before (release log, from the warm-up stage):

```
arrow, chrono-tz, cron, csv, futures, include_dir, parquet, r2d2_postgres,
refinery, rust-s3, tar, tower-http, tracing-subscriber, ureq,
utoipa-swagger-ui, zip                              — 16 entries
```

After: **none**. The same command that produced the block now produces nothing
on success and the full warm-up log when it fails.

## Verification

- `cargo fmt --check` — exit 0.
- `cargo clippy --all-targets -- -D warnings` — exit 0.
- `cargo test adapter::driving::rest::tests` — 173 passed, 0 failed.
- `cargo test --bin bike_counter data_source` — 142 passed, 18 failed; the 18
  are all `adapter::driven::postgres::*` and all panic with
  `SocketNotFoundError` (no Docker daemon here), i.e. environmental.
- `cargo test --all-targets` — compiles every test target, which is the gate a
  wrong move would break: 927 passed, 85 failed, and all 85 failing tests are in
  `adapter::driven::postgres::*` with `SocketNotFoundError`.
- `cargo build --release --locked` twice after `touch src/main.rs` — both exit 0,
  zero unused-dependency warnings, 32.6 s and 34.2 s (crate recompiled both
  times).
- The warm-up snippet was exercised locally with `/bin/sh`: the success path
  exits 0 with its log captured (16 warnings, none shown) and removes `src`;
  the broken-stub path exits 1 and prints the compiler error.

Not verified: `docker build backend/Dockerfile` itself — no Docker daemon in
this environment. CI does not build the image either (only `release.yml` on a
tag does), so the stage's behaviour on BusyBox `ash` is argued, not observed.

## Definition of done

- The release build no longer reports the sixteen false "unused dependency"
  lines, and a genuinely unused dependency would still be reported by the real
  build.
- No entry in `[dependencies]` moved, because none is test-only.
- The plan records the evidence so the next reader does not repeat the
  investigation.

## Out of scope

- `[lints.cargo] unused_dependencies = "allow"` — this would silence a useful
  lint for the real crate as well, to hide a warm-up artefact.
- Replacing the warm-up with a BuildKit `RUN --mount=type=cache` — a larger
  Dockerfile change that cannot be validated without a Docker daemon.
- Trimming the dependency set itself (e.g. the vendored `openssl`): separate
  question, separate evidence.
