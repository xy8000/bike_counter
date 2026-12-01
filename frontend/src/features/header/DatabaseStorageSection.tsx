import { formatBytes, formatNumber, formatPercent, formatTimestamp } from '../../lib/format'
import type { DatabaseStorage, DatabaseStorageTable } from './types'
import { useDatabaseStorage } from './useDatabaseStorage'

/// The context line of one table: the heap/index split, the estimated row count,
/// the dead tuples and the last autovacuum. Without it a size looks wrong right
/// after a large delete (Postgres keeps the space allocated until vacuum
/// rewrites the relation).
function tableDetail(table: DatabaseStorageTable): string {
  const vacuum = table.last_autovacuum
    ? `autovacuum ${formatTimestamp(table.last_autovacuum)}`
    : 'never autovacuumed'
  return [
    `heap ${formatBytes(table.heap_bytes)}`,
    `index ${formatBytes(table.index_bytes)}`,
    'incl. TOAST/FSM/VM',
    `≈ ${formatNumber(table.row_estimate)} rows`,
    `${formatNumber(table.dead_tuples)} dead`,
    vacuum,
  ].join(' · ')
}

/// Bar width of one row, as a percentage of the table total. Clamped to a
/// visible minimum so a tiny table still shows a sliver instead of nothing.
function barWidth(bytes: number, total: number): number {
  if (!Number.isFinite(total) || total <= 0) return 0
  return Math.min(100, Math.max(2, (bytes / total) * 100))
}

/// One size row: name, size, share of the table total, a proportional bar and an
/// optional detail line.
function StorageRow({
  name,
  totalBytes,
  detail,
  tableTotal,
}: Readonly<{ name: string; totalBytes: number; detail?: string; tableTotal: number }>) {
  return (
    <li className="flex flex-col gap-1" data-testid="storage-table">
      <div className="flex items-baseline justify-between gap-2 text-sm">
        <span className="truncate font-medium" title={name}>
          {name}
        </span>
        <span className="tabular-nums">{formatBytes(totalBytes)}</span>
        <span
          className="w-16 text-right text-xs text-muted-foreground tabular-nums"
          data-testid="storage-share"
        >
          {formatPercent(totalBytes, tableTotal)}
        </span>
      </div>
      <div className="h-1.5 overflow-hidden rounded bg-muted" aria-hidden="true">
        <div
          className="h-full rounded bg-primary"
          style={{ width: `${barWidth(totalBytes, tableTotal)}%` }}
        />
      </div>
      {detail && <span className="text-xs text-muted-foreground">{detail}</span>}
    </li>
  )
}

/// The table list plus the "why the number can stay high" note.
function StorageTables({
  storage,
  otherTables,
}: Readonly<{ storage: DatabaseStorage; otherTables: number }>) {
  return (
    <>
      <p className="text-xs text-muted-foreground">
        {formatBytes(storage.table_size_bytes)} in {formatNumber(storage.table_count)} tables,
        shares of the table total:
      </p>
      <ul className="flex flex-col gap-2">
        {storage.tables.map((table) => (
          <StorageRow
            key={table.name}
            name={table.name}
            totalBytes={table.total_bytes}
            detail={tableDetail(table)}
            tableTotal={storage.table_size_bytes}
          />
        ))}
        {otherTables > 0 && (
          <StorageRow
            name={`Other tables (${otherTables})`}
            totalBytes={storage.other_tables_bytes}
            tableTotal={storage.table_size_bytes}
          />
        )}
      </ul>
      <p className="text-xs text-muted-foreground">
        Postgres never shrinks a relation file: rows deleted by an import stay on disk until vacuum
        rewrites the table. WAL, other databases and the tiles/object storage are not included.
      </p>
    </>
  )
}

/// The loaded footprint: the database total, then the biggest tables with their
/// share and context (or an empty state), the collapsed remainder and the
/// explicit "what is not included" note.
function StorageFacts({ storage }: Readonly<{ storage: DatabaseStorage }>) {
  return (
    <>
      <dl className="flex items-baseline justify-between gap-4 text-sm">
        <dt className="text-xs font-medium text-muted-foreground">Database total</dt>
        <dd className="font-medium" data-testid="storage-total">
          {formatBytes(storage.database_size_bytes)}
        </dd>
      </dl>
      {storage.tables.length === 0 ? (
        <p className="text-sm text-muted-foreground">No table statistics available.</p>
      ) : (
        <StorageTables
          storage={storage}
          otherTables={storage.table_count - storage.tables.length}
        />
      )}
    </>
  )
}

/// The "Storage" block of the header info dialog. The footprint is fetched when
/// this section mounts (i.e. when the dialog opens) and shows a loading,
/// unavailable or empty state in place of the numbers.
export function DatabaseStorageSection() {
  const { storage, error } = useDatabaseStorage()

  return (
    <section aria-labelledby="storage-heading" className="flex flex-col gap-3 border-t pt-3">
      <h3 id="storage-heading" className="text-xs font-medium text-muted-foreground">
        Storage
      </h3>
      {error && <p className="text-sm">Unavailable</p>}
      {!error && !storage && (
        <p className="text-sm text-muted-foreground" aria-busy="true">
          Loading…
        </p>
      )}
      {storage && <StorageFacts storage={storage} />}
    </section>
  )
}
