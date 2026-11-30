-- Whether the one-time per-channel native-width fill has run on this database.
--
-- V29 added `measurement_channel_bounds.resolution_seconds` and the upgrade path
-- has to fill it once for the rows that already existed. That work belongs to
-- the `measurement_rollup` job's backfill phase (like the V24/V25 backfills), not
-- to the steady-state bounds upsert, and the job needs a record of it: probing
-- the bounds table for `NULL` widths on every refresh is a table-wide scan of the
-- data being filled, and it cannot tell "nothing to do" from "a rebuild just
-- wiped the rollups".
--
-- Separate from `backfilled` on purpose: `backfilled` decides whether the
-- analytics may read the rollup tables and must stay TRUE across a width re-fill;
-- this flag only records that the one-time upgrade fill completed. A full
-- backfill (i.e. a rebuild, expressed as `backfilled = FALSE`) re-runs the fill
-- so the widths are restored without a second manual reset.
--
-- DDL only: the fill itself runs in the `measurement_rollup` job, never in the
-- migration, so startup never blocks on a rollup scan.
ALTER TABLE measurement_rollup_state
    ADD COLUMN resolution_widths_filled BOOLEAN NOT NULL DEFAULT FALSE;
