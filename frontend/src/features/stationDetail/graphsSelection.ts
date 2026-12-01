/// The shared graphs-selection derivation used by the station-detail and
/// station-summary pages: resolve the persisted resolution level against the
/// shell's capability payload, build the graphs HATEOAS link (or `null` when the
/// pair is impossible and nothing may be fetched), and derive the chart config
/// from the response's effective resolution.
///
/// The pages differ only in their link type prefixes and their extra card
/// plumbing (exclude/disabled sets), so the derivation lives here once.
import { effectiveResolution, type EffectiveResolution, type ResolutionLevel } from './resolution'
import { graphsLink, timeframeConfig, type GraphLinks } from './sections'
import { withResolutionHint, type GranularityKey, type TimeframeConfig } from './timeframes'
import type { ResolutionCapabilities, Timeframe } from './types'

/// The settings slice the selection depends on (the hook's value is assignable).
export interface GraphsSettings {
  timeframe: Timeframe
  from: string | null
  to: string | null
  isIndividual: boolean
  resolution: ResolutionLevel | null
}

export interface GraphsSelection {
  /// The effective level and whether the pair is valid (see
  /// [`effectiveResolution`]).
  resolution: EffectiveResolution
  /// The graphs link to fetch, or `null` for an impossible stored pair.
  graphLink: string | null
}

/// Resolves the stored level and builds the graphs link. `graphLink === null`
/// means "do not fetch": the cards render the explicit notice instead.
export function graphsSelection(
  links: GraphLinks,
  settings: GraphsSettings,
  capabilities: ResolutionCapabilities | null | undefined,
): GraphsSelection {
  const resolution = effectiveResolution(
    settings.resolution,
    settings.timeframe,
    settings.from,
    settings.to,
    capabilities,
  )
  const graphLink =
    resolution.valid && resolution.granularity
      ? graphsLink(
          links,
          settings.isIndividual,
          settings.timeframe,
          settings.from,
          settings.to,
          resolution.granularity,
        )
      : null
  return { resolution, graphLink }
}

/// The chart presentation config for the selection. `responseResolution` is the
/// width the graphs response reports (the cards may be coarser than requested on
/// an unknown-width shell); it wins over the requested token so the labels
/// describe what was drawn.
export function graphsConfig(
  settings: GraphsSettings,
  selection: GraphsSelection,
  responseResolution: GranularityKey | null | undefined,
): TimeframeConfig {
  const requested = selection.resolution.granularity ?? 'day'
  return withResolutionHint(
    timeframeConfig(
      settings.isIndividual,
      settings.timeframe,
      settings.from,
      settings.to,
      responseResolution ?? requested,
    ),
    requested,
    responseResolution,
  )
}
