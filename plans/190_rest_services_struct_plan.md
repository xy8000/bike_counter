# 190 — Bundle the REST adapter's collaborators into `RestServices`

Status: implemented

## Problem

`RestApiAdapter::new` (`backend/src/adapter/driving/rest/mod.rs:173`, before this change) took sixteen
positional `Arc<dyn …Port>` collaborators plus the `RestApiConfig`, and carried
`#[allow(clippy::too_many_arguments)]` (`:172`) as the only marker of the growth. Seven call sites
repeated that list: `backend/src/main.rs:448` and six `TestApp` constructors in
`backend/src/adapter/driving/rest/tests/mod.rs` (`:145`, `:173`, `:201`, `:229`, `:309`, `:338`).

Two things made it worse than noise:

- `asset_storage` and `opendata_storage` are both `Arc<dyn AssetStorage>`, so swapping them is a
  silent behavioural change that still compiles. A 17-line argument list is skimmed, not read.
- Every capability pays for the whole list. #68 (storage footprint) touched all seven sites to thread
  one more service, which is the third change in a row that did.

`AppState` (`backend/src/adapter/driving/rest/handlers/mod.rs:52`) holds the same sixteen fields: it is
the handler-side copy of the same bundle.

## Approach

1. **`RestServices`** — `backend/src/adapter/driving/rest/handlers/mod.rs:63`. One named field per
   collaborator, no `Default`, no `Option`. It sits next to `AppState` because the two are the same
   list seen from the constructor and from the handler.
2. **`impl From<RestServices> for AppState`** — `:82`. A single mapping, so `AppState` keeps its shape
   and no handler (`rest/handlers/**`, `bff/handlers.rs`) was touched.
3. **`RestApiAdapter::new(services: RestServices, config: RestApiConfig)`** —
   `backend/src/adapter/driving/rest/mod.rs:164`. The `#[allow(clippy::too_many_arguments)]` is gone.
   `config` stays a separate argument because it is not a collaborator: it is the deployment's HTTP
   policy (the admin token decides whether the mutating routes exist at all, the concurrency limit
   bounds queued work), so two adapters over identical services legitimately differ by it. Folding it
   into the bundle would make a test that wants admin routes also responsible for re-listing every
   service.
4. **`main.rs`** builds `RestServices { … }` with named fields at the point where the old positional
   arguments were computed (`backend/src/main.rs:450`). Nothing else in the composition root moved.
5. **Test harness** — `tests/mod.rs:95`: `RestServices::for_tests()` returns the mock-backed bundle;
   one `with_x` setter exists for each collaborator a test actually overrides (counting station,
   data source, job, health + provider cache, database storage, persistent state, provider message,
   station analytics, opendata service + storage). `TestApp::with_services` (`:196`) is the single
   tail that calls `RestApiAdapter::new`. A test that overrides one collaborator is now one line.

### Why a struct and not a builder chain

The issue proposed "a builder or defaults-per-group". Named-field construction is the better shape
here, and the builder survives only where partial construction is real:

- **Production has every collaborator in scope at one point and needs all of them.** A builder would
  add `Option` fields plus `expect`/typestate generics to encode a state that cannot occur — or, worse,
  `Default`-like fallbacks for fields where no safe default exists (an empty measurement service is a
  correct-looking deployment that answers 200 with no data). The "explicit construction, adding a
  field breaks every builder" property the issue asks for is already what a struct literal gives.
- **Tests are the only partial construction.** There `for_tests()` + `with_x` *is* the builder, and it
  compiles only the collaborators a test names; the `with_x` setters mutate in place instead of
  accumulating a generic parameter per field.
- A chain would also hide the capability list. Every port here is required by some route; making them
  optional-looking would invert the signal the issue wants ("nothing forces the list to be minimal").

### What this does not fix

`RestServices` and `AppState` still hold the same sixteen-field list, so a new collaborator touches
`RestServices`, the `From` impl, `AppState` and its handler — four places, not the seven call sites.
Collapsing `AppState` into `{ services: RestServices }` is the natural next step (the issue's point 4),
but it would either rewrite every `state.<port>` access to `state.services.<port>` (all of
`rest/handlers/**` and `bff/handlers.rs`) or introduce a `Deref` that hides where the state lives. That
is a second refactor and is deliberately not in this PR.

The harness setters are market-driven: only the overrides the suite has today exist. A future test that
overrides, say, the channel service adds one three-line setter — not sixteen arguments.

## Verification

Run from the repository root on branch `refactor/rest-services-struct`:

```
cargo fmt     --manifest-path backend/Cargo.toml --check                  # clean
cargo clippy  --manifest-path backend/Cargo.toml --quiet --all-targets -- -D warnings   # clean
cargo build   --manifest-path backend/Cargo.toml --all-targets             # finished
cargo test    --manifest-path backend/Cargo.toml --quiet adapter::driving::rest::tests
# test result: ok. 173 passed; 0 failed
cargo test    --manifest-path backend/Cargo.toml --bin bike_counter data_source
# 142 passed; 18 failed — all 18 under adapter::driven::postgres::, each panicking on
# Client(Init(SocketNotFoundError("/var/run/docker.sock"))) (no Docker daemon here)
```

The whole suite was run once to prove the failure set is purely environmental: 927 passed, 85 failed,
and a scripted check over the failure names reported **zero** outside `adapter::driven::postgres::`.

Behaviour was not touched: no route, handler body, DTO, status code or `openapi.rs` entry changed; the
diff is `main.rs`, `rest/mod.rs`, `rest/handlers/mod.rs` and the test harness only.

## Definition of done

- [x] no constructor in the driving adapters takes more than ~6 collaborators (`new` takes 2)
- [x] adding a port touches the struct definition plus its construction, not every call site
- [x] the test harness constructs services explicitly, with no `..Default::default()`
- [x] no `#[allow(clippy::too_many_arguments)]` left in `adapter/driving`
- [x] `cargo fmt --check`, `clippy -D warnings`, `build --all-targets` green
- [x] the 173 REST adapter tests pass
- [x] every full-suite failure is under `adapter::driven::postgres::` (checked programmatically)
- [x] `AppState` evaluated for holding `RestServices`; decision recorded above, not implemented here

## Out of scope

- Collapsing `AppState` into `RestServices` (follow-up; see "What this does not fix")
- The `overview()` N+1 (separate issue)
- Any change to routes, payloads, response codes or the OpenAPI document
- `create_router_with_config`'s public signature, which still takes `AppState` as before
