import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import { useParams } from 'react-router-dom'
import { AlertTriangle, Database, ImageOff } from 'lucide-react'
import { Skeleton } from '@/components/ui/skeleton'
import { StationPage } from '../../components/StationPage'
import { formatNumber, formatTimestamp } from '../../lib/format'
import { ErrorBoundary } from '../../lib/ErrorBoundary'
import {
  fetchDataSourceDetail,
  fetchDataSourceStations,
  fetchDataSourceStatus,
  IMPORT_POLL_INTERVAL_MS,
} from './api'
import { DataSourceMap } from './DataSourceMap'
import { dataSourceImageUrl } from './DataSourcesList'
import { ImportHistory } from './ImportHistory'
import { FeatureBadges, ImportStatus, formatSeconds } from './ImportStatus'
import type {
  DataSourceDetail as DataSourceDetailType,
  DataSourceImport,
  DataSourceStations,
  DataSourceStatus,
} from './types'

/// One metric as its own small bordered box (the overview stats are separate
/// cards so each fact is easy to read at a glance). Compact paddings keep the
/// boxes dense — matching the metric-card language used elsewhere in the app.
function StatCard({
  label,
  children,
  className = '',
}: Readonly<{
  label: string
  children: ReactNode
  className?: string
}>) {
  return (
    <div
      className={`flex min-w-0 flex-col gap-1 rounded-lg border bg-card px-3 py-2.5 text-card-foreground shadow-sm ${className}`}
    >
      <span className="text-xs font-medium text-muted-foreground">{label}</span>
      <span className="min-w-0 text-sm font-semibold leading-snug">{children}</span>
    </div>
  )
}

/// The loading ghost for one stat box. Uses the same grid cell, border and
/// paddings as [`StatCard`] so the loaded cards appear exactly where the ghosts
/// were.
function StatCardSkeleton() {
  return (
    <div className="flex min-w-0 flex-col gap-2 rounded-lg border bg-card px-3 py-2.5 shadow-sm">
      <Skeleton className="h-3 w-24" />
      <Skeleton className="h-5 w-16" />
    </div>
  )
}

/// The remote state of one independently loaded section: its data, its first
/// load, its failure and a way to refetch after an import finished.
///
/// Each section owns an instance, so a slow or broken payload only affects its
/// own box instead of blanking the page (issue #67).
function useSection<T>(load: (id: string) => Promise<T>, dataSourceId?: string) {
  const [data, setData] = useState<T | null>(null)
  const [error, setError] = useState(false)
  const [reloadCount, setReloadCount] = useState(0)

  useEffect(() => {
    if (!dataSourceId) return
    let cancelled = false
    setError(false)
    load(dataSourceId)
      .then((next) => {
        if (!cancelled) setData(next)
      })
      .catch(() => {
        if (!cancelled) setError(true)
      })
    return () => {
      cancelled = true
    }
  }, [load, dataSourceId, reloadCount])

  // A different source must never show the previous one's payload.
  useEffect(() => {
    setData(null)
    setError(false)
  }, [dataSourceId])

  const reload = useCallback(() => setReloadCount((count) => count + 1), [])
  return { data, error, reload }
}

/// The live run of a source: the initial read decides whether an import is
/// active when the page opens, and the cheap status endpoint is polled every
/// 5 s while the run is active — or while `keepPolling` says the page is still
/// catching up with a finished run, so the convergence below gets another tick
/// instead of stopping on the old numbers.
function useRunStatus(
  dataSourceId: string | undefined,
  keepPolling: boolean,
): DataSourceStatus | null {
  const [status, setStatus] = useState<DataSourceStatus | null>(null)

  useEffect(() => {
    if (!dataSourceId) return
    let cancelled = false
    setStatus(null)
    fetchDataSourceStatus(dataSourceId)
      .then((next) => {
        if (!cancelled) setStatus(next)
      })
      .catch(() => {
        // The aggregate payload still renders; the poll retries on the next tick.
      })
    return () => {
      cancelled = true
    }
  }, [dataSourceId])

  const running = status?.last_import?.status === 'RUNNING'
  const polling = running || keepPolling
  useEffect(() => {
    if (!dataSourceId || !polling) return
    let cancelled = false
    const interval = window.setInterval(() => {
      fetchDataSourceStatus(dataSourceId)
        .then((next) => {
          if (!cancelled) setStatus(next)
        })
        .catch(() => {
          // Keep the last status visible; the next tick retries.
        })
    }, IMPORT_POLL_INTERVAL_MS)
    return () => {
      cancelled = true
      window.clearInterval(interval)
    }
  }, [dataSourceId, polling])

  return status
}

/// How many status polls a finished run may trigger before the page stops
/// re-reading the aggregates. The backend finalizes a run *before* it preloads
/// the snapshot, so the first refresh can legitimately still see the previous
/// numbers; the bound keeps a permanently failing detail request from looping.
const MAX_REFRESH_ATTEMPTS = 3

/// The data-source detail page (`/data-sources/:id`): a large image (logo or the
/// SVG fallback), a map of every provided station, feature badges (including the
/// "not available" ones) and the Data-Overview as separate stat cards.
///
/// The map, the aggregates and the import history are three independent
/// sections: each fetches on its own and fails on its own, so the page never
/// waits for the slowest payload to render anything.
export function DataSourceDetail() {
  const { dataSourceId } = useParams()
  const detail = useSection(fetchDataSourceDetail, dataSourceId)
  const stations = useSection(fetchDataSourceStations, dataSourceId)

  // The finished run the aggregates still have to catch up with. State, not a
  // ref: it keeps the status poll alive between the run's completion and the
  // refreshed payload (polling stops once no run is RUNNING).
  const [pendingRun, setPendingRun] = useState<string | null>(null)
  const status = useRunStatus(dataSourceId, pendingRun !== null)

  const latestRun = status?.last_import
  const payloadRunStartedAt = detail.data?.last_import?.started_at
  const hasPayload = detail.data !== null
  // Attempts per run, so a payload that never converges is retried a bounded
  // number of times instead of on every status poll forever.
  const refreshAttempts = useRef<{ run: string; count: number } | null>(null)

  // When a polled run finishes, its numbers landed after the snapshot was
  // computed: refetch the aggregates (and the station list, an import may have
  // added stations). The run only counts as handled once the payload actually
  // carries it — the job finalizes the run *before* it preloads the snapshot,
  // so the first response can still be the previous numbers.
  useEffect(() => {
    if (!latestRun || latestRun.status === 'RUNNING' || !hasPayload) {
      setPendingRun(null)
      return
    }
    if (payloadRunStartedAt === latestRun.started_at) {
      setPendingRun(null)
      return
    }
    const attempted =
      refreshAttempts.current?.run === latestRun.started_at ? refreshAttempts.current.count : 0
    if (attempted >= MAX_REFRESH_ATTEMPTS) {
      setPendingRun(null)
      return
    }
    refreshAttempts.current = { run: latestRun.started_at, count: attempted + 1 }
    setPendingRun(latestRun.started_at)
    detail.reload()
    stations.reload()
  }, [latestRun, payloadRunStartedAt, hasPayload, detail.reload, stations.reload])

  const reloadSections = useCallback(() => {
    detail.reload()
    stations.reload()
  }, [detail, stations])

  // The large image is one of three states. Computed as a statement so the
  // render below stays flat: the loaded image, a static placeholder when only
  // the detail request failed, and a skeleton while it is still pending.
  let image: ReactNode
  if (detail.data) {
    image = (
      <img
        src={dataSourceImageUrl(detail.data.image_url)}
        alt={detail.data.name}
        className="h-64 w-full rounded-lg border object-contain p-2 md:h-80"
      />
    )
  } else if (detail.error) {
    // A failed detail request has no image to wait for: a static placeholder
    // instead of a skeleton that pulses forever next to the error message.
    image = (
      <div
        data-testid="data-source-image-error"
        className="flex h-64 w-full items-center justify-center rounded-lg border bg-muted md:h-80"
      >
        <ImageOff aria-hidden="true" className="h-8 w-8 text-muted-foreground" />
      </div>
    )
  } else {
    image = <Skeleton className="h-64 w-full rounded-lg md:h-80" />
  }

  return (
    <StationPage
      backTo="/data-sources"
      backLabel="Back to data sources"
      errorMessage={detail.error ? 'Could not load the data source.' : undefined}
    >
      <div className="flex flex-col gap-6">
        {/* Row 1: the large image and the map, each on its own request. */}
        <section className="grid grid-cols-1 gap-4 md:grid-cols-2">
          {image}
          <MapSection stations={stations.data} error={stations.error} />
        </section>

        {detail.error && (
          <p className="text-sm text-muted-foreground">
            The data overview could not be loaded. The map is still available above and the import
            jobs are listed below.{' '}
            <button type="button" className="underline" onClick={reloadSections}>
              Retry
            </button>
          </p>
        )}

        {!detail.error && !detail.data && <DetailSkeleton />}

        {detail.data && dataSourceId && (
          <ErrorBoundary>
            <DetailContent
              detail={detail.data}
              run={status?.last_import ?? detail.data.last_import}
            />
          </ErrorBoundary>
        )}

        {/* The per-source import jobs have their own endpoint and are mounted
            outside the aggregate gate, so their request starts in parallel. */}
        {dataSourceId && <ImportHistory dataSourceId={dataSourceId} />}
      </div>
    </StationPage>
  )
}

/// The map of the provided stations: skeleton while its own payload loads, an
/// inline error when it fails — never a reason to blank the rest of the page.
function MapSection({
  stations,
  error,
}: Readonly<{ stations: DataSourceStations | null; error: boolean }>) {
  if (error) {
    return (
      <div className="flex h-64 w-full items-center justify-center rounded-lg border bg-muted p-4 text-center text-sm text-muted-foreground md:h-80">
        Could not load the station map.
      </div>
    )
  }
  if (!stations) {
    return <Skeleton className="h-64 w-full rounded-lg md:h-80" />
  }
  return <DataSourceMap stations={stations.stations} name={stations.name} />
}

/// The aggregate part of the page while its payload is in flight: the name +
/// badges block and the Data-Overview grid, with the same grid cells as the
/// loaded view so nothing jumps when the payload arrives.
function DetailSkeleton() {
  return (
    <div aria-busy="true" className="flex flex-col gap-6">
      <div className="flex flex-col gap-2">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-4 w-40" />
        <Skeleton className="h-4 w-56" />
        <div className="mt-1 flex flex-wrap gap-2">
          <Skeleton className="h-6 w-36 rounded-full" />
          <Skeleton className="h-6 w-44 rounded-full" />
          <Skeleton className="h-6 w-56 rounded-full" />
        </div>
      </div>

      <div>
        <Skeleton className="mb-3 h-5 w-44" />
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
          {Array.from({ length: 9 }, (_, index) => (
            <StatCardSkeleton key={index} />
          ))}
        </div>
      </div>
    </div>
  )
}

/// The import run's duration label: a finished run formats its seconds, a
/// still-running run shows "Unknown" and a missing run an em dash.
function formatImportDuration(run: DataSourceImport | null | undefined): string {
  if (!run) return '—'
  return run.duration_seconds !== null ? formatSeconds(run.duration_seconds) : 'Unknown'
}

function DetailContent({
  detail,
  run,
}: Readonly<{
  detail: DataSourceDetailType
  /// The newest run: live from the status endpoint while a poll is running, the
  /// snapshot's run otherwise.
  run: DataSourceImport | null
}>) {
  const failed = run?.status === 'FAILED'
  // A run that has not finished has no duration yet: show "Unknown" instead of
  // pretending it ran for a final amount of time.
  const importDuration = formatImportDuration(run)

  return (
    <div className="flex flex-col gap-6">
      {/* Row 2: name + feature badges (also the missing capabilities). */}
      <section>
        <div className="flex items-center gap-2">
          <h1 className="flex items-center gap-2 text-2xl font-bold tracking-tight">
            <Database aria-hidden="true" /> {detail.name}
          </h1>
        </div>
        <p className="mt-1 text-sm text-muted-foreground">{detail.provider_type}</p>
        <p className="mt-1 text-xs text-muted-foreground">
          Updated {formatTimestamp(detail.last_updated_at)}
        </p>
        <div className="mt-3">
          <FeatureBadges detail={detail} />
        </div>
      </section>

      {/* A failed last import is surfaced prominently. */}
      {failed && (
        <div className="flex items-start gap-2 rounded-lg border border-destructive/40 bg-destructive/10 p-3 text-sm text-destructive">
          <AlertTriangle aria-hidden="true" className="mt-0.5 shrink-0" />
          <p>
            The last import failed{run?.failure_message ? ':' : '.'} {run?.failure_message}
          </p>
        </div>
      )}

      {/* Data-Overview: the current stats as separate compact cards. */}
      <section>
        <div className="mb-3 flex flex-wrap items-baseline justify-between gap-2">
          <h2 className="text-lg font-semibold">Data overview</h2>
          {/* The aggregates only change when an import runs, so say when they
              were computed instead of pretending they are live. */}
          <p className="text-xs text-muted-foreground" data-testid="aggregates-as-of">
            Numbers as of {formatTimestamp(detail.aggregates_computed_at)}
          </p>
        </div>
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
          <StatCard label="Stations">{formatNumber(detail.station_count)}</StatCard>
          <StatCard label="Channels">{formatNumber(detail.channel_count)}</StatCard>
          <StatCard label="First data from">{formatTimestamp(detail.first_data_at)}</StatCard>
          <StatCard label="Last successful import">
            {formatTimestamp(detail.last_updated_at)}
          </StatCard>
          <StatCard label="Data imported until">{formatTimestamp(detail.imported_until)}</StatCard>

          <StatCard label="Last import">
            <ImportStatus import={run} />
          </StatCard>
          <StatCard label="Import duration">{importDuration}</StatCard>
          <StatCard label="Warnings (last import)">{run?.warning_count ?? 0}</StatCard>
          <StatCard
            label="Errors (last import)"
            className={(run?.error_count ?? 0) > 0 ? 'border-destructive/50' : ''}
          >
            {run?.error_count ?? 0}
          </StatCard>
        </div>
      </section>
    </div>
  )
}

export default DataSourceDetail
