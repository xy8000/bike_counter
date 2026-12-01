# 190 — Bundle the REST adapter's collaborators into `RestServices`

Status: merged as `9f93194` (#85)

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

`AppState` (`backend/src/adapter/driving/rest/handlers/mod.rs`) held the same sixteen fields: it was the
handler-side copy of the same bundle, and the first version of this change kept both.

## Approach

1. **`RestServices`** — `backend/src/adapter/driving/rest/handlers/mod.rs`. One named field per
   collaborator, `#[derive(Clone)]` (axum state must be cloneable), no `Default`, no `Option`.
2. **`pub type AppState = RestServices`** — the routers keep extracting `State<AppState>` and the
   handlers keep reading `state.<collaborator>`, so no handler file (`rest/handlers/**`,
   `bff/handlers.rs`) was touched, and there is no second field list to drift.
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

`RestServices` and `AppState` no longer hold the same list: `AppState` **is** `RestServices`
(`pub type AppState = RestServices`), so a new collaborator is one field in one struct and the handlers
keep reading `state.<collaborator>` unchanged. This started as the deferred follow-up — the first
version kept a second 16-field struct plus `impl From<RestServices> for AppState`, and SonarCloud
measured exactly that: 17 duplicated new lines, quality gate at 8.0 % against a 3 % threshold. The
duplication was the signal that the two definitions had no reason to exist.

What it costs: `AppState` is no longer a distinct type, so a future consumer that needs extra state
(a per-request context, a shutdown flag) has to introduce it deliberately instead of bolting another
field onto the alias. That is a feature of this shape, not a regression — the alias is honest about
"the state is the collaborator bundle".

- [x] `AppState` is `RestServices` (type alias), so the two field lists cannot drift

## Out of scope

- Any extra state on the routers (none exists today); a future need introduces a type deliberately
- The `overview()` N+1 (separate issue)
- Any change to routes, payloads, response codes or the OpenAPI document
- `create_router_with_config`'s public signature, which still takes `AppState` as before
