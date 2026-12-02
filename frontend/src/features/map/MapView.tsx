import { Marker, Popup } from '@vis.gl/react-maplibre'
import type { Map as MaplibreMap } from 'maplibre-gl'
import { ExternalLink } from 'lucide-react'
import { useMemo, useRef, useState } from 'react'
import { Link } from 'react-router-dom'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Skeleton } from '@/components/ui/skeleton'
import type { Bounds } from '../../lib/geo'
import type { StationMap } from '../stations/types'
import { stationMarkerImage } from '../../lib/map'
import {
  buildStationClusterIndex,
  clusterExpansionZoom,
  clusterMarkerKey,
  clusterStationsForView,
  isClusterFeature,
  stationFromPoint,
} from './clusterStations'
import { BaseMap } from './BaseMap'

/// The enriched identity a station popup shows, fed from the sidebar shell +
/// stats (image + description + channel count). While the shell/stats are still
/// loading the not-yet-known fields render as skeletons (same mechanism as the
/// overview) instead of popping in, so the popup does not flicker.
export interface PopupStationInfo {
  imageUrl: string
  description: string
  channelCount: number | null
}

/// The marker visual state for a station: inactive always wins (a decommissioned
/// station must look inactive even when it is the one selected in the URL), then
/// the selected station, otherwise active.
function markerState(
  station: StationMap,
  selectedStationId?: string | null,
): 'active' | 'inactive' | 'selected' {
  if (station.status === 'inactive') return 'inactive'
  if (station.id === selectedStationId) return 'selected'
  return 'active'
}

/// The popup thumbnail: the station image once the shell has loaded, otherwise a
/// skeleton while it is still pending. 40×40 with the app's `rounded-md` (8px)
/// inside the 10px card radius, and `bg-muted` behind the asset so a transparent
/// bike glyph does not disappear into the card colour.
function StationPopupIcon({
  info,
  loading,
}: Readonly<{ info: PopupStationInfo | undefined; loading: boolean }>) {
  if (info) {
    return (
      <img
        src={info.imageUrl}
        alt=""
        className="h-10 w-10 shrink-0 rounded-md border bg-muted object-cover"
      />
    )
  }
  if (loading) {
    return <Skeleton className="h-10 w-10 shrink-0 rounded-md border" />
  }
  return null
}

/// The channel-count badge once the stats have loaded, otherwise a skeleton while
/// the stats or the shell is still pending. Outline instead of `secondary`: the
/// grey wash competed with the station name, the outlined pill is a defined
/// annotation.
function StationPopupBadge({
  info,
  statsLoading,
  shellLoading,
}: Readonly<{
  info: PopupStationInfo | undefined
  statsLoading: boolean
  shellLoading: boolean
}>) {
  if (info && info.channelCount !== null) {
    return (
      <Badge variant="outline" className="mt-1.5 bg-muted/60 text-foreground">
        {info.channelCount} channel
        {info.channelCount === 1 ? '' : 's'}
      </Badge>
    )
  }
  if (statsLoading) {
    return <Skeleton className="mt-1.5 h-5 w-28 rounded-md" />
  }
  if (shellLoading) {
    return <Skeleton className="mt-1.5 h-4 w-2/3" />
  }
  return null
}

/// The station description once the shell has loaded, otherwise a skeleton while
/// it is still pending.
function StationPopupDescription({
  info,
  shellLoading,
}: Readonly<{ info: PopupStationInfo | undefined; shellLoading: boolean }>) {
  if (info) {
    if (!info.description) return null
    return (
      <p className="break-words text-xs leading-relaxed text-muted-foreground">
        {info.description}
      </p>
    )
  }
  if (shellLoading) {
    return <Skeleton className="h-3 w-3/4" />
  }
  return null
}

/// The popup body (icon + name + channel badge + description) with skeleton
/// placeholders for the not-yet-loaded shell/stats fields. Extracted from
/// `MapView` so its render function stays within the complexity budget.
function StationPopupBody({
  station,
  info,
  shellLoading,
  statsLoading,
}: Readonly<{
  station: StationMap
  info: PopupStationInfo | undefined
  shellLoading: boolean
  statsLoading: boolean
}>) {
  // The detail link keeps its short `Open detail page` accessible name (the
  // sidebar overview uses the same name, and the specs locate it by it); the
  // description ties it to *this* station for screen readers.
  const titleId = `station-popup-title-${station.id}`
  return (
    <div
      className="station-popup flex w-72 max-w-[calc(100vw_-_1.5rem)] flex-col gap-3 p-4"
      aria-busy={shellLoading || statsLoading || undefined}
    >
      {/* The tile, the title and the 44px target all start on the same line; the
          target's negative offsets keep its hit box inside the 16px padding. */}
      <div className="flex items-start gap-3">
        <StationPopupIcon info={info} loading={shellLoading} />
        <div className="min-w-0 flex-1">
          <div className="flex items-start justify-between gap-1">
            <Link
              id={titleId}
              to={`/stations/${station.id}`}
              className="line-clamp-2 min-w-0 break-words text-sm leading-snug font-semibold text-foreground hover:underline"
            >
              {station.name}
            </Link>
            <Button
              asChild
              variant="ghost"
              size="icon"
              className="-mt-1 -mr-1 size-11 shrink-0"
              aria-label="Open detail page"
              aria-describedby={titleId}
              title="Open detail page"
            >
              <Link to={`/stations/${station.id}`}>
                <ExternalLink className="size-4" />
              </Link>
            </Button>
          </div>
          <StationPopupBadge info={info} statsLoading={statsLoading} shellLoading={shellLoading} />
        </div>
      </div>
      <StationPopupDescription info={info} shellLoading={shellLoading} />
    </div>
  )
}

/// The interactive MapLibre map with the visible stations. Stations that would
/// overlap at the current zoom are grouped into a numbered circle marker
/// (supercluster): clicking a circle eases the map to the zoom where it splits,
/// so the grouped stations re-render as individual flags. Clicking a flag opens
/// the station overview panel (and a popup with the station image, name,
/// description, channel count and detail link); clicking the map void closes
/// them. The marker flag is `selected` for the station whose id matches
/// `selectedStationId` (the URL `station` param), `active`/`inactive` otherwise
/// (from the BFF-reported status). When `initialBounds` is set (from a shared
/// URL) the map fits that view on mount instead of the Münster default.
export function MapView({
  stations,
  initialBounds,
  onBounds,
  onReady,
  onSelectStation,
  onDeselect,
  selectedStationId,
  stationDetails,
  error,
  statsError,
}: Readonly<{
  stations: StationMap[] | null
  initialBounds?: Bounds | null
  onBounds: (bounds: Bounds) => void
  onReady: (map: MaplibreMap) => void
  onSelectStation: (station: StationMap) => void
  onDeselect: () => void
  selectedStationId?: string | null
  stationDetails?: Map<string, PopupStationInfo>
  error?: boolean
  statsError?: boolean
}>) {
  // The station whose popup is open (independent of the overview panel, which
  // the parent owns). Cleared on a map void click / station switch.
  const [popupStation, setPopupStation] = useState<StationMap | null>(null)
  const popupInfo = popupStation ? stationDetails?.get(popupStation.id) : undefined
  // The shell identity (icon + description) is still loading when there is no
  // entry for this station yet and the shell fetch has not errored.
  const shellLoading = popupInfo === undefined && !error
  // The channel-count badge is still loading while the stats sub-resource is
  // pending (the shell entry exists but its count is not known yet).
  const statsLoading = popupInfo?.channelCount === null && !statsError

  // The MapLibre instance this view renders into (the parent keeps its own copy
  // for the fly-to on selection). Cluster circles zoom through this instance.
  const mapRef = useRef<MaplibreMap | null>(null)
  // The current viewport, fed by BaseMap's bounds/zoom reporting: the cluster
  // circles are recomputed whenever the user pans or zooms.
  const [viewportBounds, setViewportBounds] = useState<Bounds | null>(initialBounds ?? null)
  const [zoom, setZoom] = useState<number | null>(null)

  // Rebuild the cluster index only when the station set changes (panning/
  // zooming refetches a new array per moveend, but the reference is stable in
  // between, so the index is reused across moves).
  const stationIndex = useMemo(() => buildStationClusterIndex(stations ?? []), [stations])

  // The items to render for the current view: cluster circles + ungrouped
  // station flags, each paired with a stable React key. Circle markers are
  // keyed by their sorted member station ids (see `clusterMarkerKey`) rather
  // than the Supercluster-internal cluster id, which churns when a pan/zoom
  // refetch changes the visible set — a changed key remounts the marker and
  // blinks it for a frame. Flag markers keep their station id. Empty until the
  // map has reported its first viewport.
  const viewItems = useMemo(() => {
    if (!stationIndex || !viewportBounds || zoom === null) return []
    return clusterStationsForView(stationIndex, viewportBounds, zoom).map((feature) => ({
      feature,
      key: isClusterFeature(feature)
        ? clusterMarkerKey(stationIndex, feature.properties.cluster_id)
        : stationFromPoint(feature).id,
    }))
  }, [stationIndex, viewportBounds, zoom])

  // "Click a circle to zoom into it": ease to the cluster's expansion zoom, the
  // level at which supercluster splits it into children, so the grouped
  // stations re-render as individual flags because they no longer overlap.
  const zoomToCluster = (clusterId: number, longitude: number, latitude: number) => {
    const map = mapRef.current
    if (!map || !stationIndex) return
    setPopupStation(null)
    map.easeTo({
      center: [longitude, latitude],
      zoom: clusterExpansionZoom(stationIndex, clusterId),
    })
  }

  return (
    <BaseMap
      bounds={initialBounds ?? undefined}
      onReady={(map) => {
        mapRef.current = map
        onReady(map)
      }}
      onBounds={(bounds) => {
        setViewportBounds(bounds)
        onBounds(bounds)
      }}
      onZoom={setZoom}
      navigationControl
      onVoidClick={() => {
        setPopupStation(null)
        onDeselect()
      }}
    >
      {viewItems.map(({ feature, key }) => {
        if (isClusterFeature(feature)) {
          const [longitude, latitude] = feature.geometry.coordinates
          const count = feature.properties.point_count
          return (
            <Marker key={key} longitude={longitude} latitude={latitude}>
              {/* A numbered circle instead of the stacked flags it stands for.
                  `-translate-x/y-1/2` centres it on the coordinate; the marker
                  DOM element is a child of the map container, so its click
                  bubbles up to the map's onClick — stop it here (the BaseMap
                  void-click guard ignores .maplibregl-marker clicks too). */}
              <button
                type="button"
                aria-label={`${count} stations`}
                title={`${count} stations`}
                data-count={count}
                className="station-cluster flex h-9 min-w-9 -translate-x-1/2 -translate-y-1/2 cursor-pointer items-center justify-center rounded-full border-2 border-foreground bg-primary px-1.5 text-sm leading-none font-semibold text-white shadow-lg transition-transform hover:scale-110"
                onClick={(event) => {
                  event.stopPropagation()
                  zoomToCluster(feature.properties.cluster_id, longitude, latitude)
                }}
              >
                {count}
              </button>
            </Marker>
          )
        }

        // An ungrouped station: the regular flag marker (selection/popup as
        // before). The marker DOM element is a child of the map container, so
        // its click bubbles up to the map's onClick; stop it here (the BaseMap
        // void-click guard ignores .maplibregl-marker clicks as a second layer).
        const station = stationFromPoint(feature)
        return (
          <Marker key={key} longitude={station.longitude} latitude={station.latitude}>
            <button
              type="button"
              aria-label={`Open ${station.name}`}
              className="cursor-pointer border-0 bg-transparent p-0"
              onClick={(event) => {
                event.stopPropagation()
                setPopupStation(station)
                onSelectStation(station)
              }}
            >
              {stationMarkerImage(station.name, {
                state: markerState(station, selectedStationId),
              })}
            </button>
          </Marker>
        )
      })}
      {popupStation && (
        <Popup
          longitude={popupStation.longitude}
          latitude={popupStation.latitude}
          offset={28}
          closeButton={false}
          // Override MapLibre's default popup max-width so the content lays out
          // at the width we choose instead of being squeezed (or overflowing).
          maxWidth="18rem"
        >
          <StationPopupBody
            station={popupStation}
            info={popupInfo}
            shellLoading={shellLoading}
            statsLoading={statsLoading}
          />
        </Popup>
      )}
    </BaseMap>
  )
}
