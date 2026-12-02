import { fireEvent, render, screen } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { resolutionCapabilities } from '@/test-utils/resolution'
import type { ResolutionCapabilities } from '../stationDetail/types'
import { SettingsDialog } from './SettingsDialog'
import { TrendSettingsProvider } from './TrendSettingsContext'
import type { TimeframeSettingsValue } from './useTimeframeSettings'

function makeSettings(overrides: Partial<TimeframeSettingsValue> = {}): TimeframeSettingsValue {
  return {
    timeframe: 'week',
    from: null,
    to: null,
    compare: false,
    exclude: false,
    resolution: null,
    isIndividual: false,
    apply: vi.fn(),
    setExclude: vi.fn(),
    ...overrides,
  }
}

function renderDialog(
  settings: TimeframeSettingsValue,
  {
    nativeResolutionSeconds = null,
    capabilities = resolutionCapabilities(nativeResolutionSeconds),
  }: {
    nativeResolutionSeconds?: number | null
    capabilities?: ResolutionCapabilities | null
  } = {},
) {
  const onOpenChange = vi.fn()
  render(
    <TrendSettingsProvider>
      <SettingsDialog
        open
        onOpenChange={onOpenChange}
        settings={settings}
        nativeResolutionSeconds={nativeResolutionSeconds}
        capabilities={capabilities}
      />
    </TrendSettingsProvider>,
  )
  return { onOpenChange }
}

beforeEach(() => {
  localStorage.clear()
})

describe('SettingsDialog', () => {
  it('renders the timeframe options and highlights the active one', () => {
    renderDialog(makeSettings({ timeframe: 'week' }))

    expect(screen.getByRole('heading', { name: 'Bike-Trends settings' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: '24 hours' })).toHaveAttribute(
      'aria-pressed',
      'false',
    )
    expect(screen.getByRole('button', { name: 'This week' })).toHaveAttribute(
      'aria-pressed',
      'true',
    )
    expect(screen.getByRole('button', { name: 'Last 30 days' })).toHaveAttribute(
      'aria-pressed',
      'false',
    )
    expect(screen.getByRole('button', { name: 'This year' })).toHaveAttribute(
      'aria-pressed',
      'false',
    )
    expect(screen.getByRole('button', { name: 'Individual' })).toHaveAttribute(
      'aria-pressed',
      'false',
    )
  })

  it('edits a draft on a period click and only writes it on Apply', () => {
    const settings = makeSettings({ timeframe: 'week' })
    const { onOpenChange } = renderDialog(settings)

    fireEvent.click(screen.getByRole('button', { name: 'Last 30 days' }))
    // Draft only: no write, no close.
    expect(settings.apply).not.toHaveBeenCalled()
    expect(onOpenChange).not.toHaveBeenCalled()
    expect(screen.getByRole('button', { name: 'Last 30 days' })).toHaveAttribute(
      'aria-pressed',
      'true',
    )

    fireEvent.click(screen.getByRole('button', { name: 'Apply' }))
    expect(settings.apply).toHaveBeenCalledTimes(1)
    expect(settings.apply).toHaveBeenCalledWith({
      timeframe: 'last_30_days',
      from: null,
      to: null,
      compare: false,
      resolution: 'high',
    })
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  it('seeds the draft with the finest available level when nothing is stored', () => {
    // An unknown-width source serves every slot: the finest (30 Min on the week
    // set) is the derived default, not the old hardcoded `mid`.
    renderDialog(makeSettings({ timeframe: 'week' }))
    expect(screen.getByRole('button', { name: '30 Min' })).toHaveAttribute('aria-pressed', 'true')
  })

  it('shows the date pickers and disables compare for an individual range', () => {
    const settings = makeSettings({
      timeframe: 'individual',
      isIndividual: true,
      from: '2024-01-01',
      to: '2024-02-01',
    })
    renderDialog(settings)

    const fromInput = screen.getByLabelText('From') as HTMLInputElement
    const toInput = screen.getByLabelText('To') as HTMLInputElement
    expect(fromInput).toHaveValue('2024-01-01')
    expect(toInput).toHaveValue('2024-02-01')

    fireEvent.change(fromInput, { target: { value: '2024-01-15' } })
    expect(settings.apply).not.toHaveBeenCalled()
    expect(fromInput).toHaveValue('2024-01-15')

    const compare = screen.getByRole('checkbox', { name: 'Compare previous period' })
    expect(compare).toBeDisabled()
    expect(
      screen.getByText(
        'Comparing to a previous period is not available for an individual date range.',
      ),
    ).toBeInTheDocument()
  })

  it('commits the individual range and the compare value on Apply', () => {
    const settings = makeSettings({ timeframe: 'week', compare: true })
    renderDialog(settings)

    fireEvent.click(screen.getByRole('button', { name: 'Individual' }))
    fireEvent.change(screen.getByLabelText('From'), { target: { value: '2024-01-01' } })
    fireEvent.change(screen.getByLabelText('To'), { target: { value: '2024-03-31' } })
    fireEvent.click(screen.getByRole('button', { name: 'Apply' }))

    expect(settings.apply).toHaveBeenCalledWith({
      timeframe: 'individual',
      from: '2024-01-01',
      to: '2024-03-31',
      compare: true,
      resolution: expect.any(String),
    })
  })

  it('disables Apply while the individual range is incomplete', () => {
    const settings = makeSettings({
      timeframe: 'individual',
      isIndividual: true,
      from: '2024-01-01',
      to: '2024-02-01',
    })
    renderDialog(settings)

    fireEvent.change(screen.getByLabelText('To'), { target: { value: '' } })
    expect(screen.getByRole('button', { name: 'Apply' })).toBeDisabled()
    fireEvent.click(screen.getByRole('button', { name: 'Apply' }))
    expect(settings.apply).not.toHaveBeenCalled()
  })

  it('renders resolution options from the capability payload and drafts a click', () => {
    const settings = makeSettings({ timeframe: 'week', resolution: 'mid' })
    renderDialog(settings)

    expect(screen.getByRole('button', { name: '30 Min' })).toHaveAttribute('aria-pressed', 'false')
    expect(screen.getByRole('button', { name: 'Hour' })).toHaveAttribute('aria-pressed', 'true')
    const day = screen.getByRole('button', { name: 'Day' })
    expect(day).toHaveAttribute('aria-pressed', 'false')

    fireEvent.click(day)
    expect(settings.apply).not.toHaveBeenCalled()
    expect(day).toHaveAttribute('aria-pressed', 'true')
  })

  it('never marks a disabled level as aria-pressed and explains why', () => {
    // Daily source: the week set's 30 Min/Hour slots are finer than native.
    const settings = makeSettings({ timeframe: 'week' })
    renderDialog(settings, { nativeResolutionSeconds: 86_400 })

    const halfHour = screen.getByRole('button', { name: '30 Min' })
    const hour = screen.getByRole('button', { name: 'Hour' })
    const day = screen.getByRole('button', { name: 'Day' })
    expect(halfHour).toBeDisabled()
    expect(hour).toBeDisabled()
    expect(halfHour).toHaveAttribute('aria-pressed', 'false')
    expect(hour).toHaveAttribute('aria-pressed', 'false')
    // The finest *available* level is the effective selection and is pressed.
    expect(day).not.toBeDisabled()
    expect(day).toHaveAttribute('aria-pressed', 'true')
    expect(
      screen.getByText('This source provides daily values, so finer resolutions are unavailable.'),
    ).toBeInTheDocument()

    fireEvent.click(hour)
    expect(settings.apply).not.toHaveBeenCalled()
    expect(hour).toHaveAttribute('aria-pressed', 'false')
  })

  it('seeds an impossible stored level with the finest available one and says so', () => {
    const settings = makeSettings({ timeframe: 'week', resolution: 'high' })
    renderDialog(settings, { nativeResolutionSeconds: 86_400 })

    const day = screen.getByRole('button', { name: 'Day' })
    expect(day).toHaveAttribute('aria-pressed', 'true')
    expect(screen.getByRole('button', { name: 'Hour' })).toHaveAttribute('aria-pressed', 'false')
    expect(screen.getByTestId('resolution-seed-note')).toHaveTextContent(
      'The saved resolution (30 Min) is not available for this period, so Day was selected.',
    )

    fireEvent.click(screen.getByRole('button', { name: 'Apply' }))
    expect(settings.apply).toHaveBeenCalledWith({
      timeframe: 'week',
      from: null,
      to: null,
      compare: false,
      resolution: 'low',
    })
  })

  it('reconciles the level when the period changes', () => {
    // Daily source: week keeps `low` (Day); the 30-day set also only serves its
    // `low` slot (Week), so the rank is re-derived per period.
    const settings = makeSettings({ timeframe: 'week' })
    renderDialog(settings, { nativeResolutionSeconds: 86_400 })

    expect(screen.getByRole('button', { name: 'Day' })).toHaveAttribute('aria-pressed', 'true')

    fireEvent.click(screen.getByRole('button', { name: 'Last 30 days' }))
    expect(screen.getByRole('button', { name: 'Week' })).toHaveAttribute('aria-pressed', 'true')
    expect(screen.getByRole('button', { name: 'Hour' })).toHaveAttribute('aria-pressed', 'false')
    expect(settings.apply).not.toHaveBeenCalled()

    fireEvent.click(screen.getByRole('button', { name: 'This week' }))
    expect(screen.getByRole('button', { name: 'Day' })).toHaveAttribute('aria-pressed', 'true')
  })

  it('keeps the level rank when a new individual span still offers it', () => {
    const settings = makeSettings({
      timeframe: 'individual',
      isIndividual: true,
      from: '2024-01-01',
      to: '2024-12-31',
    })
    renderDialog(settings)

    // The year set's finest slot is Day (high).
    expect(screen.getByRole('button', { name: 'Day' })).toHaveAttribute('aria-pressed', 'true')

    // A one-week span drops to the week set, where `high` is still offered (now
    // 30 Min): the rank survives, so the pressed label follows the period table.
    fireEvent.change(screen.getByLabelText('To'), { target: { value: '2024-01-07' } })
    expect(screen.getByRole('button', { name: '30 Min' })).toHaveAttribute('aria-pressed', 'true')
    expect(screen.getByRole('button', { name: 'Day' })).toHaveAttribute('aria-pressed', 'false')
  })

  it('disables a period with no available resolution and explains why', () => {
    // A monthly source cannot serve any slot of the day period (15m/30m/hour).
    const settings = makeSettings({ timeframe: 'week', resolution: null })
    renderDialog(settings, { capabilities: resolutionCapabilities(28 * 86_400) })

    const day = screen.getByRole('button', { name: '24 hours' })
    expect(day).toBeDisabled()
    expect(day).toHaveAttribute(
      'title',
      'No resolution is available for 24 hours: this source only provides values coarser than every option.',
    )

    fireEvent.click(day)
    // Still on the week period.
    expect(screen.getByRole('button', { name: 'This week' })).toHaveAttribute(
      'aria-pressed',
      'true',
    )
    expect(settings.apply).not.toHaveBeenCalled()
  })

  it('disables Apply when the draft has no available resolution', () => {
    // A monthly source on the day period: nothing can be served, so Apply must
    // not commit an impossible pair.
    const settings = makeSettings({ timeframe: 'day', resolution: null })
    renderDialog(settings, { capabilities: resolutionCapabilities(28 * 86_400) })

    expect(screen.getByRole('button', { name: 'Apply' })).toBeDisabled()
    expect(screen.getByText('No resolution is available for this period.')).toBeInTheDocument()
  })

  it('keeps every resolution selectable when the source width is unknown', () => {
    renderDialog(makeSettings({ timeframe: 'week' }), { nativeResolutionSeconds: null })

    expect(screen.getByRole('button', { name: '30 Min' })).not.toBeDisabled()
    expect(screen.getByRole('button', { name: 'Hour' })).not.toBeDisabled()
    expect(screen.getByRole('button', { name: 'Day' })).not.toBeDisabled()
    expect(screen.queryByText(/finer resolutions are unavailable/)).not.toBeInTheDocument()
  })

  it('toggles the compare checkbox inside the draft only', () => {
    const settings = makeSettings({ timeframe: 'week', compare: false })
    renderDialog(settings)

    const compare = screen.getByRole('checkbox', { name: 'Compare previous period' })
    expect(compare).not.toBeDisabled()
    fireEvent.click(compare)
    expect(compare).toBeChecked()
    expect(settings.apply).not.toHaveBeenCalled()
  })

  it('keeps the app-global and the shareable exclude flag in sync via the switch', () => {
    const settings = makeSettings({ timeframe: 'week', exclude: false })
    renderDialog(settings)

    const sw = screen.getByRole('switch', { name: /Exclude new stations from trends/ })
    expect(sw).toHaveAttribute('data-state', 'unchecked')

    fireEvent.click(sw)

    expect(settings.setExclude).toHaveBeenCalledWith(true)
    // The context setter ran too, flipping the switch and persisting to storage.
    expect(
      screen.getByRole('switch', { name: /Exclude new stations from trends/ }),
    ).toHaveAttribute('data-state', 'checked')
    expect(localStorage.getItem('bike-counter.trends.exclude_new_stations')).toBe('true')
  })

  it('discards the draft on Cancel without writing it', () => {
    const settings = makeSettings({ timeframe: 'week' })
    const { onOpenChange } = renderDialog(settings)

    fireEvent.click(screen.getByRole('button', { name: 'Last 30 days' }))
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }))

    expect(settings.apply).not.toHaveBeenCalled()
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  it('closes the dialog through the Apply button', () => {
    const { onOpenChange } = renderDialog(makeSettings({ timeframe: 'week' }))

    fireEvent.click(screen.getByRole('button', { name: 'Apply' }))
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })

  it('closes the dialog through its close button', () => {
    const { onOpenChange } = renderDialog(makeSettings({ timeframe: 'week' }))

    fireEvent.click(screen.getByRole('button', { name: 'Close' }))
    expect(onOpenChange).toHaveBeenCalledWith(false)
  })
})
