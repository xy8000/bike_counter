import { useEffect, useState } from 'react'
import { Button } from '@/components/ui/button'
import { Checkbox } from '@/components/ui/checkbox'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Switch } from '@/components/ui/switch'
import { cn } from '@/lib/utils'
import {
  nativeResolutionNote,
  periodHasAvailableResolution,
  periodUnavailableReason,
  reconcileLevel,
  resolutionOptionViews,
  type ResolutionOptionView,
} from '../stationDetail/resolution'
import { TIMEFRAMES, TIMEFRAME_ORDER } from '../stationDetail/timeframes'
import type { FixedTimeframe, ResolutionCapabilities, Timeframe } from '../stationDetail/types'
import {
  defaultIndividualRange,
  type TimeframeSettingsDraft,
  type TimeframeSettingsValue,
} from './useTimeframeSettings'
import { useTrendSettings } from './TrendSettingsContext'
import { TrendSettingsIllustration } from './TrendSettingsIllustration'

/// The timeframe options rendered as one-click choices (the "dropdown" of the
/// settings): the four fixed intervals plus the "Individual" date range.
const TIMEFRAME_OPTIONS: { value: Timeframe; label: string }[] = [
  ...TIMEFRAME_ORDER.map((key) => ({ value: key as Timeframe, label: TIMEFRAMES[key].label })),
  { value: 'individual', label: 'Individual' },
]

/// A draft seeded from the applied settings. A stored level the period/source
/// cannot serve is replaced by the finest available level (never shown as the
/// active, unselectable option); the change is reported separately.
function seedDraft(
  settings: TimeframeSettingsValue,
  capabilities: ResolutionCapabilities | null | undefined,
): { draft: TimeframeSettingsDraft; note: string | null } {
  const views = resolutionOptionViews(settings.timeframe, settings.from, settings.to, capabilities)
  const resolution = reconcileLevel(settings.resolution, views)
  let note: string | null = null
  if (settings.resolution && settings.resolution !== resolution) {
    const saved = views.find((view) => view.level === settings.resolution)
    const selected = views.find((view) => view.level === resolution)
    note =
      selected && saved
        ? `The saved resolution (${saved.label}) is not available for this period, so ${selected.label} was selected.`
        : 'The saved resolution is not available for this period.'
  }
  return {
    draft: {
      timeframe: settings.timeframe,
      from: settings.from,
      to: settings.to,
      compare: settings.compare,
      resolution,
    },
    note,
  }
}

/// The Bike-Trends settings dialogue shared by the detail and summary pages: the
/// timeframe (one-click options incl. "Individual" with two date pickers), the
/// resolution level, the compare-previous checkbox (disabled for a custom range)
/// and the exclude-new-stations switch.
///
/// Every timeframe/range/resolution/compare edit changes a local **draft** only:
/// no URL write, no cookie write and no refetch. `Apply` commits the draft (the
/// only write path), `Cancel` and the close button discard it.
export function SettingsDialog({
  open,
  onOpenChange,
  settings,
  nativeResolutionSeconds = null,
  capabilities = null,
}: Readonly<{
  open: boolean
  onOpenChange: (open: boolean) => void
  settings: TimeframeSettingsValue
  /// The coarsest native bucket width of the page's source(s), if known. Used
  /// for the readable "source provides ..." note.
  nativeResolutionSeconds?: number | null
  /// The page shell's per-period slots and their availability. `null`/absent is
  /// a shell cached before this field existed: the dialog falls back to the
  /// legacy all-available table (the backend still clamps). An empty map offers
  /// no levels.
  capabilities?: ResolutionCapabilities | null
}>) {
  const { excludeNewStations, setExcludeNewStations } = useTrendSettings()
  const { setExclude } = settings
  const [draft, setDraft] = useState<TimeframeSettingsDraft>(
    () => seedDraft(settings, capabilities).draft,
  )
  const [seedNote, setSeedNote] = useState<string | null>(null)

  // Re-seed on every open: the draft is discarded when the dialog closes (X,
  // Escape, Cancel or Apply), so reopening always starts from the applied state.
  useEffect(() => {
    if (!open) return
    const seeded = seedDraft(settings, capabilities)
    setDraft(seeded.draft)
    setSeedNote(seeded.note)
    // Intentionally only on the open transition: editing the applied settings
    // while the dialog is open (e.g. the exclude switch) must not clobber edits.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open])

  const isIndividual = draft.timeframe === 'individual'
  const resolutionViews = resolutionOptionViews(draft.timeframe, draft.from, draft.to, capabilities)
  const resolutionNote = nativeResolutionNote(nativeResolutionSeconds)
  const selectedResolution = draft.resolution
    ? resolutionViews.find((view) => view.level === draft.resolution && !view.disabled)
    : undefined
  const rangeReady = !isIndividual || (draft.from !== null && draft.to !== null)
  const canApply = selectedResolution !== undefined && rangeReady

  const chooseTimeframe = (timeframe: Timeframe) => {
    setDraft((current) => {
      let range: { from: string | null; to: string | null }
      if (timeframe !== 'individual') {
        range = { from: null, to: null }
      } else if (current.timeframe === 'individual' && current.from && current.to) {
        range = { from: current.from, to: current.to }
      } else {
        range = defaultIndividualRange()
      }
      const views = resolutionOptionViews(timeframe, range.from, range.to, capabilities)
      return {
        ...current,
        timeframe,
        ...range,
        resolution: reconcileLevel(current.resolution, views),
      }
    })
    setSeedNote(null)
  }

  const chooseDate = (field: 'from' | 'to', value: string) => {
    setDraft((current) => {
      const from = field === 'from' ? value || null : current.from
      const to = field === 'to' ? value || null : current.to
      const views = resolutionOptionViews('individual', from, to, capabilities)
      return { ...current, from, to, resolution: reconcileLevel(current.resolution, views) }
    })
  }

  const applyDraft = () => {
    if (!canApply || !selectedResolution) return
    settings.apply({
      timeframe: draft.timeframe,
      from: draft.from,
      to: draft.to,
      compare: draft.compare,
      resolution: selectedResolution.level,
    })
    onOpenChange(false)
  }

  const periodDisabled = (option: { value: Timeframe }) =>
    option.value !== 'individual' &&
    !periodHasAvailableResolution(option.value as FixedTimeframe, capabilities)

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>Bike-Trends settings</DialogTitle>
          <DialogDescription>
            Choose the period, the comparison and how the trend metrics are generated. Apply saves
            the changes; Cancel discards them.
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-4">
          <div>
            <span className="text-sm font-medium">Period</span>
            <div className="mt-2 flex flex-wrap gap-2">
              {TIMEFRAME_OPTIONS.map((option) => {
                const disabled = periodDisabled(option)
                return (
                  <button
                    key={option.value}
                    type="button"
                    onClick={() => chooseTimeframe(option.value)}
                    disabled={disabled}
                    aria-pressed={draft.timeframe === option.value}
                    title={disabled ? periodUnavailableReason(option.label) : undefined}
                    className={cn(
                      'rounded-md border px-3 py-1.5 text-sm transition-colors',
                      disabled && 'cursor-not-allowed opacity-50',
                      draft.timeframe === option.value
                        ? 'border-primary bg-primary text-primary-foreground'
                        : !disabled && 'hover:bg-muted',
                    )}
                  >
                    {option.label}
                  </button>
                )
              })}
            </div>
          </div>

          {isIndividual && (
            <div className="grid grid-cols-1 gap-3 rounded-lg border p-3 sm:grid-cols-2">
              <div className="space-y-1.5">
                <Label htmlFor="from-date">From</Label>
                <Input
                  id="from-date"
                  type="date"
                  value={draft.from ?? ''}
                  onChange={(event) => chooseDate('from', event.target.value)}
                />
              </div>
              <div className="space-y-1.5">
                <Label htmlFor="to-date">To</Label>
                <Input
                  id="to-date"
                  type="date"
                  value={draft.to ?? ''}
                  onChange={(event) => chooseDate('to', event.target.value)}
                />
              </div>
            </div>
          )}

          <div>
            <span className="text-sm font-medium">Resolution</span>
            <div className="mt-2 flex flex-wrap gap-2">
              {resolutionViews.map((option: ResolutionOptionView) => {
                const pressed = !option.disabled && draft.resolution === option.level
                return (
                  <button
                    key={option.level}
                    type="button"
                    onClick={() =>
                      setDraft((current) => ({ ...current, resolution: option.level }))
                    }
                    disabled={option.disabled}
                    aria-pressed={pressed}
                    title={
                      option.disabled
                        ? `${option.label} unavailable: the source does not provide values that fine`
                        : `Resolution ${option.label}`
                    }
                    className={cn(
                      'rounded-md border px-3 py-1.5 text-sm transition-colors',
                      option.disabled && 'cursor-not-allowed opacity-50',
                      pressed
                        ? 'border-primary bg-primary text-primary-foreground'
                        : !option.disabled && 'hover:bg-muted',
                    )}
                  >
                    {option.label}
                  </button>
                )
              })}
            </div>
            {resolutionNote && (
              <p className="mt-2 text-xs text-muted-foreground">{resolutionNote}</p>
            )}
            {seedNote && (
              <p className="mt-2 text-xs text-muted-foreground" data-testid="resolution-seed-note">
                {seedNote}
              </p>
            )}
            {resolutionViews.length > 0 && resolutionViews.every((view) => view.disabled) && (
              <p className="mt-2 text-xs text-destructive">
                No resolution is available for this period.
              </p>
            )}
            {isIndividual && !rangeReady && (
              <p className="mt-2 text-xs text-muted-foreground">
                Choose both dates to apply an individual range.
              </p>
            )}
          </div>

          <div
            className={cn(
              'flex items-center gap-2',
              isIndividual && 'pointer-events-none opacity-50',
            )}
          >
            <Checkbox
              id="compare-previous"
              checked={draft.compare}
              disabled={isIndividual}
              onCheckedChange={(checked) =>
                setDraft((current) => ({ ...current, compare: checked === true }))
              }
            />
            <Label
              htmlFor="compare-previous"
              className={cn('cursor-pointer', isIndividual && 'cursor-not-allowed')}
            >
              Compare previous period
            </Label>
          </div>
          {isIndividual && (
            <p className="text-xs text-muted-foreground">
              Comparing to a previous period is not available for an individual date range.
            </p>
          )}
        </div>

        <div className="flex items-start gap-3 rounded-lg border p-3">
          <Switch
            id="exclude-new-stations"
            checked={excludeNewStations}
            onCheckedChange={(checked) => {
              const value = checked === true
              // Keep the app-global flag (header + cards + localStorage) and the
              // shareable URL in sync, so a shared link restores the filter.
              setExcludeNewStations(value)
              setExclude(value)
            }}
            className="mt-0.5"
          />
          <Label
            htmlFor="exclude-new-stations"
            className="min-w-0 cursor-pointer flex-col items-start gap-0.5 leading-snug"
          >
            <span className="whitespace-nowrap">Exclude new stations from trends</span>
            <span className="text-xs font-normal text-muted-foreground">
              Only include stations that were already open before the compared period, so stations
              added during the period cannot skew the trends.
            </span>
          </Label>
        </div>

        <TrendSettingsIllustration excludeNewStations={excludeNewStations} />

        <DialogFooter>
          <Button type="button" variant="outline" onClick={() => onOpenChange(false)}>
            Cancel
          </Button>
          <Button type="button" onClick={applyDraft} disabled={!canApply}>
            Apply
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
