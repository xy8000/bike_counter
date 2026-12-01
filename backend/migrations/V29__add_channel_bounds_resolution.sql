-- The coarsest native bucket width (seconds) of each channel's measurements.
--
-- The detail/summary graphs must not claim a finer bucket than the source can
-- deliver: a daily-only source summed into hourly windows emits one non-empty
-- `00:00` bucket per day, which looks like a broken hourly chart. The coarsest
-- per-row `measurements.resolution_seconds` is therefore persisted per channel
-- on the bounds aggregate the analytics already read (one indexed row lookup,
-- never a scan of `measurements`).
--
-- Nullable on purpose: `NULL` means "not known yet" (a channel the rollup job
-- has not reached, or one without rows), and the API then behaves exactly as
-- before (no clamping). The rollup job fills/merges the value with `MAX`, so a
-- channel that ingests several resolutions reports its coarsest width.
--
-- DDL only: the one-time fill runs in the `measurement_rollup` job, never in
-- the migration, so startup never blocks on a history scan.
ALTER TABLE measurement_channel_bounds
    ADD COLUMN resolution_seconds BIGINT;
