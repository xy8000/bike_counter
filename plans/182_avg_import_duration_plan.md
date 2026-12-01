# 182 - Average import duration counts only successful runs

Status: merged as `e3260bf` (#71)

## Problem

Issue [#69](https://github.com/xy8000/bike_counter/issues/69): a data source shows
"Average import duration: 12s", but the average is defined over **successful**
imports only. The number was polluted because three writers stored runs that did
not succeed as `FINISHED`:

- a **cancelled** import was finished as `FINISHED` (and its `failure_message`
  cleared), and a cancelled run is usually the shortest one — it biased the
  average **downwards**;
- an **orphaned** `RUNNING` run was re-labelled `FINISHED` even when its
  aggregate job ended `FAILED`/`CANCELLED`, again with
  `failure_message = NULL`, so the reason was lost;
- the history table consequently showed aborted imports as successful (green
  status, no error).

The AVG query and the domain default were already correct: they filter
`status = 'FINISHED'` only. The defect was in the **writers**, not in the query.

## Root cause

1. `backend/src/core/application/data_source_update_service.rs:567-597` — the
   `Err(DomainError::Cancelled)` arm called
   `import_run_repository.finish(run_id, now)`, which stores
   `status = 'FINISHED', failure_message = NULL`
   (`backend/src/adapter/driven/postgres/import_run_repository.rs:104-122`). Every
   cancellation path that surfaces as `DomainError::Cancelled` (operator
   cancellation, graceful stop) landed in the successful bucket.
2. `backend/src/adapter/driven/postgres/import_run_repository.rs:309-347`
   (`finalize_orphaned_running`, called every watcher tick from
   `backend/src/core/application/job_reconciliation_service.rs:94-102`) rewrote a
   `RUNNING` run to `FINISHED` for **any** terminal job status:
   `SET status = 'FINISHED', ..., failure_message = NULL ... j.status IN
   ('FINISHED', 'FAILED', 'CANCELLED')`. A failed/cancelled aggregate job became
   a successful run and the evidence was removed.
3. `backend/src/core/application/data_source_update_service.rs:518-560` — a
   not-completed (deadline-limited) import was finalized with
   `finish_with_facts(...)` → `FINISHED`. This one is **intended** behaviour: a
   partial batch succeeded, the watermark is checkpointed and the next run
   resumes from there (see the decision below).

## Approach

**No new status value.** `ImportRunStatus` keeps `RUNNING`/`FINISHED`/`FAILED`
(`backend/src/core/domain/data_source/import_run.rs:19-24`); adding `CANCELLED`
would ripple through the DTO, the UI and every consumer for no gain. A cancelled
import ends `FAILED` with the short message `cancelled`.

**The three writers now record the truth:**

1. **Cancelled arm** (`data_source_update_service.rs:567`) — records the run via
   `fail_with_facts(run_id, now, "cancelled", facts)` instead of `finish(...)`,
   with the same warning/error counters the generic error arm stores. The run
   ends `FAILED` + `failure_message = "cancelled"` and no longer enters the
   average. The per-source job-metadata phase still says `FINISHED` on purpose:
   the import stopped gracefully with its watermark checkpointed and the source
   must not look stuck; the aggregate job is finalized as `CANCELLED` separately.
2. **Orphan reaper** (`import_run_repository.rs:309`) — the job-linked `UPDATE`
   maps the job status faithfully:
   `job FINISHED → run FINISHED`, `job FAILED|CANCELLED → run FAILED` with
   `failure_message = "abandoned: aggregate job <status>"`, keeping
   `finished_at = COALESCE(j.finished_at, now())`. The message is written with
   `COALESCE(dsi.failure_message, ...)`, so an existing non-null
   `failure_message` is never overwritten. The unlinked safety net
   (`job_id IS NULL`) has no job status to mirror and keeps its historical
   `FINISHED` outcome.
3. **Partial runs** (`data_source_update_service.rs:518`) — behaviour unchanged:
   a deadline-limited import stays `FINISHED`, because a partial batch did
   succeed and its watermark is checkpointed. A comment at the site states the
   decision and its consequence for the average.

**The average query stays as it is** — `status = 'FINISHED'` only
(`import_run_repository.rs:274-285` and the domain default in
`import_run_port.rs:79-102`). No `error_count = 0` condition is added: a run
that finished with per-station errors still succeeded as an import, and that is
the number the operator asked for. The fix belongs in the writers.

**No historical backfill migration.** A per-source run can legitimately finish
while its aggregate job ends `FAILED`/`CANCELLED`, because *another* source in
the same job failed or was cancelled — the run's own import succeeded and it was
correctly `FINISHED`. Job status alone is therefore not evidence about a run, and
a backfill keyed on it (`data_source_imports.job_id → jobs.status`) would corrupt
correct rows. The original failure text of the genuinely wrong rows is gone (it
was nulled), so a backfill could only guess. The fix is forward-only: runs
written from this change on are correct, and the inflated historical average
shrinks naturally as new runs accumulate. This is documented here rather than
implemented.

## Verification

- Repository tests (Postgres test container — **CI only**, no Docker daemon in
  the development container):
  - `list_page_by_data_source_returns_window_total_and_average` is extended with
    a cancelled run (`FAILED` + `"cancelled"`, 1 s) and an orphaned run under a
    `FAILED` job that the reaper finalizes to `FAILED` +
    `"abandoned: aggregate job FAILED"`. Both stay out of
    `average_duration_seconds` (still `Some(20)` over the 10 s/20 s/30 s
    successful runs) while `total` grows.
  - `finalize_orphaned_running_maps_the_terminal_job_status_faithfully` covers
    job `FINISHED → FINISHED` (no message), job `FAILED → FAILED` + message, job
    `CANCELLED → FAILED` + message, an existing `failure_message` being
    preserved, and `finished_at` mirroring the job's finish time.
- Unit test `cancelled_import_ends_the_run_failed_with_a_message`
  (`data_source_update_service`) asserts the `Cancelled` arm leaves the run
  `FAILED` with `failure_message = "cancelled"` and a `finished_at`.
- `cancelled_source_logs_when_import_run_fail_fails` (renamed from
  `..._finish_fails`) keeps covering the best-effort logging of a failing run
  write on the cancellation path.
- Frontend: unchanged — `ImportHistory.tsx` already renders
  `average_duration_seconds` and the `—` fallback, and only `FINISHED`/`FAILED`
  wire values are involved.

## Definition of done

- [x] The `Cancelled` arm records the run `FAILED` with the message `cancelled`
- [x] `finalize_orphaned_running` maps job `FINISHED → FINISHED`,
      `FAILED|CANCELLED → FAILED` with `abandoned: aggregate job <status>`
- [x] An existing non-null `failure_message` is never overwritten by the reaper
- [x] `finished_at` still mirrors `COALESCE(j.finished_at, now())`
- [x] The average query keeps filtering `status = 'FINISHED'` only
- [x] Partial (deadline-limited) runs stay `FINISHED`, with the decision
      documented at the call site
- [x] No new `ImportRunStatus` variant, no DTO/UI change
- [x] Repository test extended with a cancelled run and an orphan-finalized
      failed-job run (asserts both stay out of the average)
- [x] New reaper mapping test (four cases incl. message preservation)
- [x] `data_source_update_service` test for the `Cancelled` arm
- [x] Plan documents why no historical backfill is done (multi-source reasoning)
- [x] `cargo fmt --check`, `cargo clippy --all-targets -D warnings`,
      `cargo build --all-targets` green; non-Postgres unit tests green locally
- [x] Postgres-backed tests run in CI (no Docker daemon here)

## Out of scope

- A historical backfill migration (see Approach — job status is not evidence)
- A distinct `CANCELLED` status in the enum, DTO, API or UI
- Excluding finished-with-errors runs (`error_count > 0`) from the average
- Import scheduling, retry policy and failure alerting
- Per-run `duration_seconds`, which already reflects the stored timestamps
