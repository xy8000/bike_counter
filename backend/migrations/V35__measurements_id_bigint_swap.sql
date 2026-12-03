-- V35 — make the bigint identity the primary key of `measurements`.
--
-- Cost: one primary-key index build over the whole table (~48 M rows; the bigint
--   btree is roughly 1 GB). DROP COLUMN and RENAME COLUMN are catalog-only, so
--   there is no heap rewrite. ACCESS EXCLUSIVE for the duration of the index
--   build.
-- Reversible: NO. This is the point of no return: dropping the UUID `id` column
--   destroys the previous ids irreversibly. The 16 B/row they occupied in the
--   heap are *not* reclaimed by this migration either — DROP COLUMN only marks
--   the attribute dead; the space comes back only with a heap rewrite (VACUUM
--   FULL or pg_repack). The immediate saving is index-only: `measurements_pkey`
--   (the UUID btree V35 drops) plus the redundant overlap index V33 dropped.
--
-- No backup step exists. This migration does not dump the database and nothing
-- in the repository does it for you; there is no runbook. If you want a way
-- back, take your own dump before the window, and know that restoring it also
-- undoes every other write the window made. Before V35 runs, V34 alone is undone
-- by `DROP COLUMN measurement_id` — schema only; see V34's header for what that
-- does not reclaim.
--
-- Public contract break: the id stops being a UUID. `GET
--   /api/v1/measurements/{id}` takes an integer path parameter instead of a
--   UUID, and the `id` field of both `MeasurementDto` and `RawMeasurementDto`
--   is a JSON number instead of a string. Any client that parses, caches or
--   compares those ids must change with this deployment.
--
-- The four statements must stay in this order and in this one transaction:
--   1. dropping the old primary key also drops the `measurements_pkey` index and
--      frees the constraint name;
--   2. dropping the UUID `id` column is catalog-only;
--   3. renaming `measurement_id` to `id` keeps the identity property and its
--      sequence (rename does not touch the default or the sequence);
--   4. adding the primary key builds `measurements_pkey` on the new `id`, which
--      identity already made NOT NULL, so no extra validation pass is needed.
--
-- The guards run first and in the same transaction: a schema that does not have
-- the V34 staging column (or that has it as something other than bigint, or an
-- `id` that is no longer uuid) aborts the migration instead of dropping the live
-- `id`. That makes a re-application on the already-migrated schema impossible —
-- the failure is the point, which is also why `DROP CONSTRAINT` below has no
-- `IF EXISTS`.
--
-- The unique key `measurements_channel_timestamp_resolution_key` and the
-- `measurements_no_overlap` trigger are untouched; they do not reference the id.
DO $$
DECLARE
    staged_type text;
    live_type text;
BEGIN
    SELECT format_type(a.atttypid, a.atttypmod)
      INTO staged_type
      FROM pg_attribute a
      JOIN pg_class c ON c.oid = a.attrelid
      JOIN pg_namespace n ON n.oid = c.relnamespace
     WHERE n.nspname = 'public'
       AND c.relname = 'measurements'
       AND a.attname = 'measurement_id'
       AND a.attnum > 0
       AND NOT a.attisdropped;

    IF staged_type IS NULL THEN
        RAISE EXCEPTION 'V35: measurements.measurement_id does not exist; this schema is not the one V34 leaves behind (already swapped?), refusing to drop the live id';
    END IF;
    IF staged_type <> 'bigint' THEN
        RAISE EXCEPTION 'V35: measurements.measurement_id is %, not bigint; refusing to swap it for the primary key', staged_type;
    END IF;

    SELECT format_type(a.atttypid, a.atttypmod)
      INTO live_type
      FROM pg_attribute a
      JOIN pg_class c ON c.oid = a.attrelid
      JOIN pg_namespace n ON n.oid = c.relnamespace
     WHERE n.nspname = 'public'
       AND c.relname = 'measurements'
       AND a.attname = 'id'
       AND a.attnum > 0
       AND NOT a.attisdropped;

    IF live_type IS DISTINCT FROM 'uuid' THEN
        RAISE EXCEPTION 'V35: measurements.id is %, not uuid; this schema is not the one this migration expects', COALESCE(live_type, 'missing');
    END IF;
END $$;

ALTER TABLE measurements DROP CONSTRAINT measurements_pkey;
ALTER TABLE measurements DROP COLUMN id;
ALTER TABLE measurements RENAME COLUMN measurement_id TO id;
ALTER TABLE measurements ADD CONSTRAINT measurements_pkey PRIMARY KEY (id);
