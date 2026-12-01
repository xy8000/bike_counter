import { formatBytes, formatNumber, formatPercent, formatTimestamp } from '../../lib/format'
import type { DatabaseStorage, DatabaseStorageTable } from './types'
import { useDatabaseStorage } from './useDatabaseStorage'

/// Bar width of one row, as a percentage of the table total. Clamped to a
/// visible minimum so a tiny table still shows a sliver instead of nothing —
/// but only when it has bytes at all, so `0 %` never draws a bar.
function barWidth(bytes: number, total: number): number {
  if (!Number.isFinite(bytes) || bytes <= 0) return 0
  if (!Number.isFinite(total) || total <= 0) return 0
  return Math.min(100, Math.max(2, (bytes / total) * 100))
}

/// The context line of one table: the heap/index split, the row estimate, and
/// only the numbers worth a second look. `0 dead` on every row is noise, and a
/// vacuum date only matters once there is something to vacuum, so both appear
/// conditionally. Without this line a size looks wrong right after a large
/// delete (Postgres keeps the space until vacuum rewrites the relation).
function TableContext({ table }: Readonly<{ table: DatabaseStorageTable }>) {
  const parts: Array<{ key: string; text: string; warning?: boolean }> = [
    { key: 'heap', text: `heap ${formatBytes(table.heap_bytes)}` },
    { key: 'index', text: `index ${formatBytes(table.index_bytes)}` },
    { key: 'rows', text: `${formatNumber(table.row_estimate)} rows` },
  ]
  if (table.dead_tuples > 0) {
    parts.push({ key: 'dead', text: `${formatNumber(table.dead_tuples)} dead`, warning: true })
    parts.push({
      key: 'vacuum',
      text: table.last_autovacuum
        ? `autovacuum ${formatTimestamp(table.last_autovacuum)}`
        : 'never autovacuumed',
    })
  }

  return (
    <p className="flex flex-wrap items-baseline gap-x-2 text-xs text-muted-foreground">
      {parts.map((part, position) => (
        <span
          key={part.key}
          className={[
            position < parts.length - 1
              ? "after:ml-2 after:content-['·'] after:text-muted-foreground/50"
              : '',
            part.warning ? 'font-medium text-amber-700 dark:text-amber-400' : '',
          ]
            .filter(Boolean)
            .join(' ')}
        >
          {part.text}
        </span>
      ))}
    </p>
  )
}

/// One size row: name, size and share on one line, a proportional bar, and the
/// context line. The name truncates instead of pushing the numbers out, which is
/// what keeps the columns readable at 360 px.
function StorageRow({
  name,
  totalBytes,
  table,
  tableTotal,
}: Readonly<{
  name: string
  totalBytes: number
  table?: DatabaseStorageTable
  tableTotal: number
}>) {
  return (
    <li className="flex flex-col gap-1.5" data-testid="storage-table">
      <div className="grid grid-cols-[minmax(0,1fr)_auto_auto] items-baseline gap-x-3 text-sm">
        <span className="truncate font-medium" title={name}>
          {name}
        </span>
        <span className="tabular-nums">{formatBytes(totalBytes)}</span>
        <span
          className="w-14 text-right text-xs text-muted-foreground tabular-nums"
          data-testid="storage-share"
        >
          {formatPercent(totalBytes, tableTotal)}
        </span>
      </div>
      <div className="h-1 overflow-hidden rounded-full bg-muted" aria-hidden="true">
        <div
          className="h-full rounded-full bg-primary/80"
          style={{ width: `${barWidth(totalBytes, tableTotal)}%` }}
        />
      </div>
      {table && <TableContext table={table} />}
    </li>
  )
}

/// The loaded footprint: the database total once (in the section header), then
/// the tables with their share and context, the collapsed remainder, and the
/// note that answers both "why is it bigger than heap + index" and "why is it
/// still 16 GB".
function StorageFacts({ storage }: Readonly<{ storage: DatabaseStorage }>) {
  const otherTables = storage.table_count - storage.tables.length

  if (storage.tables.length === 0) {
    return <p className="text-sm text-muted-foreground">No table statistics available.</p>
  }

  return (
    <>
      <p className="text-xs text-muted-foreground">
        {formatNumber(storage.table_count)} tables, shares of the table total.
      </p>
      <ul className="flex flex-col gap-3">
        {storage.tables.map((table) => (
          <StorageRow
            key={table.name}
            name={table.name}
            totalBytes={table.total_bytes}
            table={table}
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
        Sizes include indexes, TOAST, FSM and VM. Postgres does not shrink a relation file after
        deletes — the space stays until vacuum rewrites it. WAL, other databases and the tile/object
        storage are not included.
      </p>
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
      <div className="flex items-baseline justify-between gap-3">
        <h3 id="storage-heading" className="text-xs font-medium text-muted-foreground">
          Storage
        </h3>
        {storage && (
          <span className="text-sm font-medium tabular-nums" data-testid="storage-total">
            {formatBytes(storage.database_size_bytes)}
          </span>
        )}
      </div>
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
