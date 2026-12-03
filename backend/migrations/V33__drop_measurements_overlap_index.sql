-- V33 — drop the redundant overlap-guard index.
--
-- Cost: catalog-only (DROP INDEX) — no table rewrite, no index build. Takes an
--   ACCESS EXCLUSIVE lock on `measurements` for the few milliseconds the catalog
--   update needs.
-- Reversible: yes. `CREATE INDEX measurements_channel_resolution_time_idx ON
--   measurements (channel_id, resolution_seconds, timestamp);` restores the
--   exact index V14 created (a plain build; it also blocks writes while it runs).
--
-- V14 added this index to make the overlap guard's `EXISTS` cheap. V15 replaced
-- that predicate with a single `ORDER BY timestamp DESC LIMIT 1` lookup. The
-- surviving unique key `measurements_channel_timestamp_resolution_key`
-- (channel_id, timestamp, resolution_seconds) does serve that lookup, but not
-- the way the dropped index did. Because `resolution_seconds` is the third
-- column, not the second, the unique key can only give equality on `channel_id`
-- and a backward range scan on `timestamp`. Postgres prints
-- `resolution_seconds = $2` as a third `Index Cond`, but that term does not
-- narrow the scan range: the scan still walks every index entry of the channel
-- below the query timestamp, newest first, and discards the ones at other
-- resolutions until it reaches the predecessor row. The cost is therefore
-- proportional to the number of newer rows that channel has at *other*
-- resolutions. Measured on a synthetic fixture (one channel, 100 days of 300 s
-- rows, 900 s rows only in its first five days): 6 buffers / 0.03 ms with the
-- three-column index, 152 buffers / 1.05 ms after this migration, because the
-- scan walks back over ~28 800 entries to reach the last 900 s row.
--
-- That is bounded but not O(log n). When the channel has a single resolution —
-- the normal shape, since a channel belongs to one source at one native width —
-- the first entry below the timestamp already matches and the lookup costs what
-- it did before. This is the trade the operator chose: one index worth of write
-- amplification and ~1.5 GB at 48 M rows, in exchange for a guard that can scan
-- back through the channel's finer-resolution history when a channel has
-- switched resolutions.
--
-- The guard must never fall back to a sequential scan. The EXPLAIN in the plan's
-- "Manual EXPLAIN for the operator" section checks that on the real database.
--
-- Why not DROP INDEX CONCURRENTLY: refinery applies each migration file inside
-- one transaction, and CONCURRENTLY cannot run in a transaction block. The
-- window is already holding the table, so the short lock is acceptable.
--
-- The drop is guarded: V14 created this index, so a missing one means the schema
-- is not the one this migration was written for. Failing loudly beats a silent
-- no-op that would leave the operator believing the index is gone.
DO $$
BEGIN
    IF to_regclass('public.measurements_channel_resolution_time_idx') IS NULL THEN
        RAISE EXCEPTION 'V33: public.measurements_channel_resolution_time_idx does not exist, so this migration cannot drop it; the schema is not the one V14 leaves behind';
    END IF;
END $$;

DROP INDEX public.measurements_channel_resolution_time_idx;
