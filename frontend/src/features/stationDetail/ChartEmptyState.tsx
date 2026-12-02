import { cn } from '@/lib/utils'

/// Shared empty state for the station-detail charts. Keeps the look and wording
/// consistent across the bar chart, the donut and the radar when a period has no
/// traffic yet, so every chart degrades the same way.
export function ChartEmptyState({
  message = 'No data for this period.',
  className,
  testId,
}: Readonly<{
  message?: string
  className?: string
  /// Optional `data-testid`, so an e2e/unit assertion can target the notice.
  testId?: string
}>) {
  return (
    <div className={cn('flex items-center justify-center', className)} data-testid={testId}>
      <p className="text-sm text-muted-foreground">{message}</p>
    </div>
  )
}
