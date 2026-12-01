-- The instant a failed or cancelled import invalidated the stored analytics
-- snapshot (issue #67).
--
-- `stale` alone could not order two writers: the on-demand fallback computes
-- from a snapshot taken at `computed_at`, and an invalidation that happened
-- *after* that computation must not be cleared by the older fallback arriving
-- last. `invalidated_at` records when the invalidation happened, so the upsert
-- keeps `stale` unless its own `computed_at` is newer than the invalidation.
-- NULL means the row was never invalidated.
ALTER TABLE data_source_analytics
    ADD COLUMN invalidated_at TIMESTAMPTZ;
