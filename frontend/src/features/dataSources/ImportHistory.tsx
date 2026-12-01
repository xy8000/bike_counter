import { useEffect, useState } from 'react'
import { useSearchParams } from 'react-router-dom'
import { CircleCheck, CircleX, Loader2 } from 'lucide-react'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Skeleton } from '@/components/ui/skeleton'
import { formatTimestamp } from '../../lib/format'
import {
  fetchDataSourceImports,
  IMPORT_PAGE_SIZE_OPTIONS,
  IMPORT_POLL_INTERVAL_MS,
  parsePageParam,
  parsePageSizeParam,
} from './api'
import { RunningDuration, formatSeconds } from './ImportStatus'
import type { DataSourceImport, DataSourceImports } from './types'

/// The paginated import-run history table of a data source plus the average run
/// duration (calculated server-side over all finished runs). Each run is one
/// row: start time, duration, status, warnings, errors, new measurements and
/// new stations. While any visible run is RUNNING the page is polled so those
/// counters update live.
///
/// The page size and the current page live in the URL (`?page_size=25&page=2`,
/// issue #62) — the URL is the single source of truth, so every view is
/// shareable and nothing has to be persisted on the client or the server.
export function ImportHistory({ dataSourceId }: Readonly<{ dataSourceId: string }>) {
  const [searchParams, setSearchParams] = useSearchParams()
  const pageSize = parsePageSizeParam(searchParams.get('page_size'))
  const page = parsePageParam(searchParams.get('page'))
  const offset = (page - 1) * pageSize

  const [imports, setImports] = useState<DataSourceImports | null>(null)
  const [error, setError] = useState(false)

  useEffect(() => {
    let cancelled = false
    setImports(null)
    setError(false)
    fetchDataSourceImports(dataSourceId, offset, pageSize)
      .then((data) => {
        if (!cancelled) setImports(data)
      })
      .catch(() => {
        if (!cancelled) setError(true)
      })
    return () => {
      cancelled = true
    }
  }, [dataSourceId, offset, pageSize])

  // Keep the live counters fresh while a run is running. The initial load and
  // explicit paging keep their skeleton/error handling; a failed background
  // refresh silently keeps the last successful page.
  const anyRunning = imports?.items.some((run) => run.status === 'RUNNING') ?? false
  useEffect(() => {
    if (!anyRunning) return
    let cancelled = false
    const interval = window.setInterval(() => {
      fetchDataSourceImports(dataSourceId, offset, pageSize)
        .then((data) => {
          if (!cancelled) setImports(data)
        })
        .catch(() => {
          // Keep the last successful page visible; the next tick retries.
        })
    }, IMPORT_POLL_INTERVAL_MS)
    return () => {
      cancelled = true
      window.clearInterval(interval)
    }
  }, [anyRunning, dataSourceId, offset, pageSize])

  // A shared link can outlive the rows it points at (jobs are pruned): when the
  // requested page is past the end, fall back to the last page that exists
  // instead of showing an empty table.
  useEffect(() => {
    if (!imports || imports.total === 0 || imports.items.length > 0) return
    const lastPage = Math.max(1, Math.ceil(imports.total / pageSize))
    if (page <= lastPage) return
    const params = new URLSearchParams(searchParams)
    if (lastPage <= 1) params.delete('page')
    else params.set('page', String(lastPage))
    setSearchParams(params, { replace: true })
  }, [imports, page, pageSize, searchParams, setSearchParams])

  // A new page size starts at the first page; replace (not push) so the browser
  // history does not fill up with every size the user tried.
  const changePageSize = (next: number) => {
    const params = new URLSearchParams(searchParams)
    params.set('page_size', String(next))
    params.delete('page')
    setSearchParams(params, { replace: true })
  }

  // Paging pushes a history entry, so back/forward walk the pages like any other
  // navigation.
  const changePage = (next: number) => {
    const params = new URLSearchParams(searchParams)
    if (next <= 1) params.delete('page')
    else params.set('page', String(next))
    setSearchParams(params)
  }

  return (
    <section aria-label="Import history">
      <div className="mb-3 flex flex-wrap items-baseline justify-between gap-2">
        <h2 className="text-lg font-semibold">Import jobs</h2>
        <div className="flex flex-wrap items-baseline gap-4">
          {imports?.average_duration_seconds != null && (
            <p className="text-sm text-muted-foreground">
              Average import duration:{' '}
              <span className="font-medium text-foreground">
                {formatSeconds(imports.average_duration_seconds)}
              </span>
            </p>
          )}
          <label className="flex items-center gap-2 text-sm text-muted-foreground">
            Rows per page{' '}
            <select
              aria-label="Rows per page"
              className="rounded-md border bg-background px-2 py-1 text-sm text-foreground"
              value={String(pageSize)}
              onChange={(event) => changePageSize(Number(event.target.value))}
            >
              {pageSizeOptions(pageSize).map((size) => (
                <option key={size} value={size}>
                  {size}
                </option>
              ))}
            </select>
          </label>
        </div>
      </div>

      {!error && imports === null && (
        <div aria-busy="true" className="flex flex-col gap-2">
          <Skeleton className="h-5 w-full" />
          <Skeleton className="h-5 w-full" />
          <Skeleton className="h-5 w-3/4" />
        </div>
      )}

      {error && <p className="text-sm text-muted-foreground">Could not load the import jobs.</p>}

      {!error && imports?.items.length === 0 && (
        <p className="text-sm text-muted-foreground">No import jobs recorded yet.</p>
      )}

      {!error && imports && imports.items.length > 0 && (
        <>
          <div className="overflow-x-auto rounded-lg border">
            <table className="w-full min-w-[56rem] border-collapse text-sm">
              <thead>
                <tr className="border-b bg-muted/50 text-left text-xs font-medium text-muted-foreground">
                  <th className="px-3 py-2 font-medium">Start time</th>
                  <th className="px-3 py-2 font-medium">Duration</th>
                  <th className="px-3 py-2 font-medium">Status</th>
                  <th className="px-3 py-2 text-right font-medium">Warnings</th>
                  <th className="px-3 py-2 text-right font-medium">Errors</th>
                  <th className="px-3 py-2 text-right font-medium">New measurements</th>
                  <th className="px-3 py-2 text-right font-medium">New stations</th>
                </tr>
              </thead>
              <tbody>
                {imports.items.map((run) => (
                  <RunRow key={`${run.started_at}-${run.status}`} run={run} />
                ))}
              </tbody>
            </table>
          </div>
          <ImportPagination imports={imports} page={page} onPageChange={changePage} />
        </>
      )}
    </section>
  )
}

/// The select options: the presets, plus the current value when a hand-edited
/// URL asks for a size that is not one of them (so the control still reflects
/// what is being shown rather than silently jumping to a preset).
function pageSizeOptions(pageSize: number): number[] {
  if (IMPORT_PAGE_SIZE_OPTIONS.includes(pageSize)) return [...IMPORT_PAGE_SIZE_OPTIONS]
  return [...IMPORT_PAGE_SIZE_OPTIONS, pageSize].sort((left, right) => left - right)
}

/// The Previous/Next footer of the import-run history.
function ImportPagination({
  imports,
  page,
  onPageChange,
}: Readonly<{
  imports: DataSourceImports
  page: number
  onPageChange: (page: number) => void
}>) {
  const pageSize = Math.max(1, imports.limit)
  const start = imports.offset + 1
  const end = imports.offset + imports.items.length
  const pageCount = Math.max(1, Math.ceil(imports.total / pageSize))

  return (
    <nav
      aria-label="Import history pagination"
      className="mt-3 flex flex-wrap items-center justify-between gap-3 text-sm text-muted-foreground"
    >
      <span>
        Showing {start}-{end} of {imports.total} import jobs
      </span>
      <span>
        Page {page} of {pageCount}
      </span>
      <div className="flex items-center gap-2">
        <Button
          type="button"
          variant="outline"
          size="sm"
          onClick={() => onPageChange(page - 1)}
          disabled={page <= 1}
        >
          Previous
        </Button>
        <Button
          type="button"
          variant="outline"
          size="sm"
          onClick={() => onPageChange(page + 1)}
          disabled={end >= imports.total}
        >
          Next
        </Button>
      </div>
    </nav>
  )
}

function ImportRunStatusBadge({ status }: Readonly<{ status: DataSourceImport['status'] }>) {
  if (status === 'RUNNING') {
    return (
      <Badge variant="secondary">
        <Loader2 aria-hidden="true" className="h-3 w-3 animate-spin" />
        RUNNING
      </Badge>
    )
  }
  if (status === 'FAILED') {
    return (
      <Badge variant="destructive">
        <CircleX aria-hidden="true" className="h-3 w-3" />
        FAILED
      </Badge>
    )
  }
  return (
    <Badge variant="outline" className="text-emerald-600 dark:text-emerald-400">
      <CircleCheck aria-hidden="true" className="h-3 w-3" />
      FINISHED
    </Badge>
  )
}

/// The duration cell content: the final duration, the live elapsed time of a
/// running run, or "Unknown" for a terminal run without a duration.
function RunDuration({ run }: Readonly<{ run: DataSourceImport }>) {
  if (run.duration_seconds !== null) {
    return <>{formatSeconds(run.duration_seconds)}</>
  }
  if (run.status === 'RUNNING') {
    return <RunningDuration startedAt={run.started_at} />
  }
  return <>Unknown</>
}

function RunRow({ run }: Readonly<{ run: DataSourceImport }>) {
  return (
    <tr data-testid="import-run-row" className="border-b last:border-b-0">
      <td className="px-3 py-2 whitespace-nowrap">{formatTimestamp(run.started_at)}</td>
      <td className="px-3 py-2 whitespace-nowrap">
        <RunDuration run={run} />
      </td>
      <td className="px-3 py-2 whitespace-nowrap">
        <ImportRunStatusBadge status={run.status} />
      </td>
      <td className="px-3 py-2 text-right tabular-nums">{run.warning_count}</td>
      <td className="px-3 py-2 text-right tabular-nums">{run.error_count}</td>
      <td className="px-3 py-2 text-right tabular-nums">{run.added_measurements}</td>
      <td className="px-3 py-2 text-right tabular-nums">{run.added_stations}</td>
    </tr>
  )
}
