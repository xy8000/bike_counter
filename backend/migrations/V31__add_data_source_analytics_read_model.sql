-- The per-data-source aggregates behind the data-sources detail page, computed
-- once by the import job instead of on every request (issue #67).
--
-- `GET /api/bff/data-sources/{id}` used to rebuild these numbers from ~8
-- sequential query rounds per request (station rows, every channel id, one
-- `EXISTS` probe per month of the current year, the newest run, two message
-- counts). None of that changes between imports: stations and channels are
-- written by the import path only, and the coverage probes describe
-- measurements that are already stored. The run's success path now computes the
-- row once (after the run is finalized) and the detail endpoint is a
-- primary-key read.
--
-- A dedicated table rather than `data_source_persistent_state` (a key/value
-- blob no schema validates) or columns on `data_sources` (the provider
-- configuration, read by every provider path, where a wide nullable analytics
-- block does not belong): the fields are typed and validated, `stale` is a
-- first-class invariant, and the row has exactly one writer.
CREATE TABLE data_source_analytics (
    data_source_id UUID PRIMARY KEY
        REFERENCES data_sources(id) ON DELETE CASCADE,
    -- Counting stations / channels of the source at computation time.
    station_count BIGINT NOT NULL,
    channel_count BIGINT NOT NULL,
    -- Persisted measurement bounds of the source (maintained by the import
    -- flow), copied so the detail payload needs no second read.
    first_data_at TIMESTAMPTZ,
    last_data_at TIMESTAMPTZ,
    -- "Full current year coverage" as checked at computation time, plus the end
    -- of the local calendar month that answer covers. The badge stops being
    -- reported once that instant has passed: a row computed in December must not
    -- keep claiming January of the next year.
    has_full_current_year BOOLEAN NOT NULL,
    coverage_checked_until TIMESTAMPTZ,
    -- The newest import run (the run this snapshot was computed from) and its
    -- counters, copied so the detail read is one row and not a second query.
    -- All NULL for a source that has never imported.
    last_import_id UUID,
    -- The run status as persisted: only the three states the domain knows.
    -- Without the CHECK an unexpected value would parse to a 400 on the detail
    -- page instead of failing at the write that produced it.
    last_import_status TEXT
        CHECK (last_import_status IN ('RUNNING', 'FINISHED', 'FAILED')),
    last_import_started_at TIMESTAMPTZ,
    last_import_finished_at TIMESTAMPTZ,
    last_import_failure_message TEXT,
    last_import_added_measurements BIGINT NOT NULL DEFAULT 0,
    last_import_added_stations BIGINT NOT NULL DEFAULT 0,
    last_import_warning_count BIGINT NOT NULL DEFAULT 0,
    last_import_error_count BIGINT NOT NULL DEFAULT 0,
    -- When the numbers were computed (not when they last changed).
    computed_at TIMESTAMPTZ NOT NULL,
    -- A failed or cancelled import changed data after the computation: the row
    -- is kept (the last known numbers beat none) but must not be served as
    -- current. The next detail read recomputes and clears it.
    stale BOOLEAN NOT NULL DEFAULT FALSE
);
