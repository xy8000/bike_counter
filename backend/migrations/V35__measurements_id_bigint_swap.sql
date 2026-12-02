-- V35 — make the bigint identity the primary key of `measurements`.
--
-- Cost: one primary-key index build over the whole table (~48 M rows; the bigint
--   btree is roughly 1 GB). DROP COLUMN and RENAME COLUMN are catalog-only, so
--   there is no heap rewrite. ACCESS EXCLUSIVE for the duration of the index
--   build.
-- Reversible: NO. This is the point of no return: dropping the UUID `id` column
--   discards the previous ids, and nothing reconstructs them. Undo only by
--   restoring the pre-window backup named in the maintenance runbook; before V35
--   runs, V34 alone is undone with `DROP COLUMN measurement_id`.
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
-- The unique key `measurements_channel_timestamp_resolution_key` and the
-- `measurements_no_overlap` trigger are untouched; they do not reference the id.
ALTER TABLE measurements DROP CONSTRAINT measurements_pkey;
ALTER TABLE measurements DROP COLUMN id;
ALTER TABLE measurements RENAME COLUMN measurement_id TO id;
ALTER TABLE measurements ADD CONSTRAINT measurements_pkey PRIMARY KEY (id);
