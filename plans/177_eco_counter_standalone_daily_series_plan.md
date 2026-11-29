# 177 - Eco-Counter daily series moved out of `chartData` into a standalone Flight record

Status: implemented

## Context

Issue [#58](https://github.com/xy8000/bike_counter/issues/58): importing a site's
daily series fails although the dashboard still serves the numbers.

`GET /site/{id}?granularity=P1D&year={year}` on both
`hessen-mobil.eco-counter.com` (site `300022489`) and
`duesseldorf.eco-counter.com` (site `100005014`) returns `200` with a full body,
but the document contains `chartData` **0** times while carrying 1300+
`timestamp`/`counts` occurrences. [`parse_daily_series`](backend/src/adapter/driven/eco_counter/scraping/parsing.rs:389)
therefore took the `first_field(payload, "chartData")` error path and the whole
site was reported as `InvalidData` by the adapter
([`adapter.rs`](backend/src/adapter/driven/eco_counter/scraping/adapter.rs:415)).

### Root cause

The series is no longer an object field. It is emitted as its **own Flight
record holding a bare array**:

```
4c:[{"travelMode":"bike","value":…}]                          <- summary, no `data`
4d:[{"travelMode":"bike","data":[{"timestamp":…,"traffic":{"counts":…}}]}]
4e:[{"direction":"in","directionName":…,"data":[…]}, …]        <- direction split
4f:[{"data":[…]}]                                              <- overall total
```

The parser looked for a field name (`chartData`) that no longer exists.

Record order differs per tenant, and one record is a decoy:

- **Hessen**: `4c` (bike, no `data`) → `4d` (bike, 332 points).
- **Düsseldorf**: `4c` (bike, no `data`) → `4f` (overall, 326 points) →
  `4e` (in/out split) → `4d` (bike, 326 points).

So neither "first `bike` entry" nor "first array carrying `data`" is correct:
the first would select an empty series, the second Düsseldorf's overall total
(direction-blind) instead of the bike series the adapter must import.

## Goals

1. `parse_daily_series` accepts the new standalone-record shape, keyed by the
   *entry* (`travelMode`, `data`), not by a wrapper field name.
2. Selection stays tenant- and order-independent: a `bike` entry **with data**
   always wins, an empty `bike` summary never beats a populated series, and the
   direction-blind overall total is only used when nothing else is available.
3. The `chartData` shape keeps working unchanged (old payloads, fixtures,
   direct `text/x-component` responses).
4. No behaviour change for a payload that carries neither shape: still an
   `Err`, still `InvalidData` at the adapter boundary.

## Approach

- New `chart_entries(payload)` returns the candidate entries: from `chartData`
  when that field exists (previous code path, same error text when it is not an
  array), otherwise from every Flight record body that is an array of
  `data`-carrying objects — all such records contribute, so the result does not
  depend on record order.
- New `entry_rank(entry)` scores candidates: `3` = `bike` with data, `2` =
  populated series without `travelMode`/`direction` (the overall total), `1` =
  `bike` without data (the summary decoy), `0` = everything else.
  `select_series_entry` takes the highest rank (first occurrence wins a tie),
  and keeps the historical "a lone unnamed series is used" fallback when every
  candidate ranks `0`.
- `RawChartEntry` gains a `direction` field so the ranking can tell the
  direction-split series apart from the overall one.
- No new dependency, no schema change, no config change.

## Tests

| Test | Covers |
|---|---|
| `parses_standalone_series_array_without_chart_data` | new shape, Hessen record order (decoy `4c` before `4d`) |
| `standalone_series_prefers_bike_over_overall_and_direction_records` | Düsseldorf record order (`4f`/`4e` before `4d`) |
| `standalone_series_rejects_payload_with_no_series_array` | error path preserved |
| existing `chartData` tests | old shape unchanged |

The two new tests are proven to fail against the pre-fix parser (the first two
because `chartData` is absent, the third because the old parser also errored —
kept as an invariant).

## Definition of done

- [x] Root cause reproduced against the live payloads and in a unit test
- [x] `parse_daily_series` parses the standalone shape
- [x] `bike` + data wins over the decoy summary and over the overall total
- [x] `chartData` path unchanged
- [x] Tests added; new tests demonstrably fail without the fix
- [x] `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings` clean
- [x] `cargo test` green for the eco-counter module
- [x] This plan file kept current
