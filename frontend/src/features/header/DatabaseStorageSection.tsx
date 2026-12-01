import { formatBytes, formatNumber, formatPercent } from '../../lib/format'
import type { DatabaseStorage } from './types'
import { useDatabaseStorage } from './useDatabaseStorage'

/// What a table is *for*, in the reader's terms. This dialog is shown to someone
/// asking "how much space does this take", not to someone browsing `pg_class`:
/// `measurement_hourly` is "Hourly summaries", `measurement_channel_bounds` is
/// "Data coverage". Unknown tables fall back to the humanised identifier, so a
/// new one still reads as words instead of `some_new_table`.
const TABLE_LABELS: Record<string, string> = {
  measurements: 'Raw measurements',
  measurement_daily: 'Daily summaries',
  measurement_hourly: 'Hourly summaries',
  measurement_channel_bounds: 'Data coverage',
  measurement_rollup_state: 'Rollup state',
  data_source_imports: 'Import history',
  data_source_analytics: 'Data-source overview',
  jobs: 'Background jobs',
  opendata_files: 'Open-data files',
  counting_stations: 'Counting stations',
  channels: 'Channels',
}

function tableLabel(name: string): string {
  const known = TABLE_LABELS[name]
  if (known) return known
  const words = name.split('_').join(' ')
  return words.charAt(0).toUpperCase() + words.slice(1)
}

/// Bar width of one row, strictly proportional to its share. There is no
/// minimum: a 2 % floor turned every small table into a stray dot that read as a
/// bullet, and a bar that claims 2 % for a 0.1 % table is simply wrong. Below
/// ~1 % the bar is effectively invisible, which is the honest picture — the
/// exact number is in the percentage column.
function barWidth(bytes: number, total: number): number {
  if (!Number.isFinite(bytes) || bytes <= 0) return 0
  if (!Number.isFinite(total) || total <= 0) return 0
  return Math.min(100, (bytes / total) * 100)
}

/// One size row. Size and share have fixed widths, so both columns line up from
/// row to row; the label truncates instead of pushing them out of place, which
/// is what keeps the three columns stable at 320 px. The raw table name stays in
/// the `title` for anyone who needs it.
function StorageRow({
  name,
  totalBytes,
  tableTotal,
}: Readonly<{ name: string; totalBytes: number; tableTotal: number }>) {
  return (
    <li className="flex min-w-0 flex-col gap-1.5" data-testid="storage-table">
      <div className="flex min-w-0 items-baseline gap-3 text-sm">
        {/* Two lines below `sm` instead of an ellipsis: at 320 px the column is
            too narrow for the longest labels and "Data-source overv…" is worse
            than a second line. From `sm` up there is room for one line. */}
        <span
          className="line-clamp-2 min-w-0 flex-1 leading-snug sm:line-clamp-none sm:truncate"
          title={name}
        >
          {tableLabel(name)}
        </span>
        <span className="w-16 shrink-0 text-right tabular-nums">{formatBytes(totalBytes)}</span>
        {/* The bar already shows the proportion; on a phone the column costs more
            (it truncates every label) than the number adds. */}
        <span
          className="hidden w-14 shrink-0 text-right text-xs text-muted-foreground tabular-nums sm:block"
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
    </li>
  )
}

/// The loaded footprint: the database total once (in the section header), then
/// the tables with their share, the collapsed remainder, and one plain sentence
/// about what the number does and does not include.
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
      <ul className="flex min-w-0 flex-col gap-3">
        {storage.tables.map((table) => (
          <StorageRow
            key={table.name}
            name={table.name}
            totalBytes={table.total_bytes}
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
        Space freed by deleted data is reclaimed later. WAL, other databases and the map tiles are
        not counted.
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
    <section
      aria-labelledby="storage-heading"
      className="flex min-w-0 flex-col gap-3 border-t pt-3"
    >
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
