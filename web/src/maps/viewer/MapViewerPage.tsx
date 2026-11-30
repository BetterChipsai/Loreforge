import { useQuery } from '@tanstack/react-query'
import { Link, useNavigate } from '@tanstack/react-router'
import { ArrowLeft, Layers, Pencil, X } from 'lucide-react'
import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useMap } from 'react-leaflet'

import { ApiRequestError } from '@/api/client'
import { type AreaView, mapQuery, type MapView, type PinView } from '@/api/maps'
import { usePlayers } from '@/api/users'
import { setViewAs, useViewerScope, type ViewerScope } from '@/api/viewer'
import { SealLabel } from '@/components/audience'
import { NotFound } from '@/components/NotFound'
import type { RichTextContext } from '@/components/RichText'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/cn'
import { setCurrentUniverse } from '@/lib/currentUniverse'
import { useErrorMessage } from '@/lib/errors'
import { useDocumentTitle } from '@/lib/useDocumentTitle'
import { type MapAnchor, markerOf, type Measurable } from '@/maps/anchors'
import { drawOrder, stackKey } from '@/maps/areaGeometry'
import { MapArea } from '@/maps/MapArea'
import { MapCanvas } from '@/maps/MapCanvas'
import { boxToBounds, mapSpace, type MapSpace, toLatLng, toLeafletZoom } from '@/maps/mapCoords'
import { isSealed, placeKey } from '@/maps/places'
import { PinMarker } from '@/maps/PinMarker'

import { floorsOf, hasLegend, visibleParts } from './legend'
import { MapLegend } from './MapLegend'
import { partTarget, wayBack } from './navigation'
import { PartHoverCard, PartPopover } from './PartPopovers'
import { PinSearch } from './PinSearch'
import { useMapViewer, type CentreRequest } from './useMapViewer'
import { useMediaQuery } from './useMediaQuery'

const NO_PINS: readonly PinView[] = []
const NO_AREAS: readonly AreaView[] = []

/**
 * A map for any viewer (SPEC §8, DESIGN.md "Map view"): `?pin=` opens centred on a pin, `?area=`
 * fitted to an area (a visible pin wins), `?from=` is the map a drill-down came from. Hidden and
 * missing maps look the same (INV-4), and so do hidden and missing pins and areas.
 */
export function MapViewerPage({
  mapId,
  pin,
  area,
  from,
}: {
  mapId: string
  pin: string | null
  area: string | null
  from: string | null
}) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const map = useQuery(mapQuery(scope, mapId))
  useDocumentTitle(map.data?.title)
  const universeId = map.data?.universe.id
  useEffect(() => {
    if (universeId) setCurrentUniverse(universeId)
  }, [universeId])

  if (map.isPending) {
    return (
      <p role="status" className="text-muted">
        {t('common.loading')}
      </p>
    )
  }
  // A failed background refetch keeps showing what was loaded.
  if (map.isLoadingError) {
    if (map.error instanceof ApiRequestError && map.error.status === 404) return <NotFound />
    return <Alert tone="error">{toMessage(map.error).message}</Alert>
  }
  // One viewer per map: nothing (legend, highlight, popover) carries over to a drilled-down map.
  return <MapViewer key={map.data.id} map={map.data} scope={scope} pinId={pin} areaId={area} from={from} />
}

/** A pin or an area that opened its popover: where it points and where focus goes back. */
interface OpenPart {
  part: PinView | AreaView
  anchor: Measurable
  focus: HTMLElement
}

/** A pin or an area whose label the pointer is over. */
interface HoveredPart {
  part: PinView | AreaView
  element: HTMLElement
}

function MapViewer({
  map,
  scope,
  pinId,
  areaId,
  from,
}: {
  map: MapView
  scope: ViewerScope
  pinId: string | null
  areaId: string | null
  from: string | null
}) {
  const { t } = useTranslation('mapViewer')
  const { t: tm } = useTranslation('maps')
  const navigate = useNavigate()
  // While a DM views as a player, the map comes without its DM block; `isDm` is false too.
  const dm = scope.isDm ? (map.dm ?? undefined) : undefined
  const isDm = Boolean(dm)
  const { names } = usePlayers(isDm)
  const viewer = useMapViewer(map, pinId, areaId)
  const { legend, setFloor, setOverlay, setGroup, choose } = viewer

  // Keyed on the numbers, not the image object a refetch replaces: every pin and area reads it.
  const width = map.image?.width
  const height = map.image?.height
  const nativeZoom = map.image?.nativeZoom
  const space = useMemo(
    () =>
      width !== undefined && height !== undefined && nativeZoom !== undefined
        ? mapSpace({ width, height, nativeZoom })
        : null,
    [width, height, nativeZoom],
  )
  const groups = useMemo(() => new Map((map.groups ?? []).map((group) => [group.id, group])), [map.groups])
  const layers = map.layers
  const floorNames = useMemo(
    () => new Map(floorsOf({ layers }).map((floor) => [floor.id, floor.name])),
    [layers],
  )
  const allPins = map.pins ?? NO_PINS
  const pins = useMemo(
    () => visibleParts(allPins, legend.floorId, legend.groupIds, groups),
    [allPins, legend.floorId, legend.groupIds, groups],
  )
  // Largest first, so smaller areas inside larger ones lie on top and stay clickable; all of
  // them under the pins (Leaflet's overlay pane is below its marker pane).
  const allAreas = map.areas ?? NO_AREAS
  const areas = useMemo(
    () => drawOrder(visibleParts(allAreas, legend.floorId, legend.groupIds, groups)),
    [allAreas, legend.floorId, legend.groupIds, groups],
  )
  const areaStack = stackKey(areas)

  // Handlers keep their identity, so hundreds of memoized pins don't redraw on every change.
  const [popover, setPopover] = useState<OpenPart | null>(null)
  const [hovered, setHovered] = useState<HoveredPart | null>(null)
  const canHover = useMediaQuery('(hover: hover)')
  const mapId = map.id
  const activate = useCallback(
    (part: PinView | AreaView, at: MapAnchor) => {
      const target = partTarget(part, mapId)
      setHovered(null)
      if (target.kind === 'page') void navigate(target.href)
      else if (target.kind === 'map') void navigate(target.href)
      else setPopover({ part, anchor: at.anchor, focus: at.focus })
    },
    [mapId, navigate],
  )
  const onActivatePin = useCallback(
    (pin: PinView, element: HTMLElement) => activate(pin, { anchor: element, focus: markerOf(element) }),
    [activate],
  )
  const onActivateArea = useCallback((area: AreaView, at: MapAnchor) => activate(area, at), [activate])
  const onHover = useCallback((part: PinView | AreaView, element: HTMLElement | null) => {
    if (!part.linkPage) return
    setHovered((current) => (element ? { part, element } : current?.part.id === part.id ? null : current))
  }, [])

  const context = useMemo<RichTextContext>(
    () => ({
      mentions: map.mentions ?? [],
      ...(dm
        ? {
            mentionStatus: new Map(dm.mentions.map((mention) => [mention.pageId, mention.status])),
            secretEffective: new Map(dm.secretBlocks.map((block) => [block.id, block.effectiveAudience])),
            names,
          }
        : {}),
    }),
    [map.mentions, dm, names],
  )
  const partContext = (part: PinView | AreaView): RichTextContext => ({
    mentions: map.mentions ?? [],
    ...(part.dm
      ? {
          mentionStatus: new Map((part.dm.mentions ?? []).map((mention) => [mention.pageId, mention.status])),
          names,
        }
      : {}),
  })

  // On phones the legend is a bottom sheet the reader opens; on wide screens it sits beside the map.
  const [sheetOpen, setSheetOpen] = useState(false)
  const sheetToggle = useRef<HTMLButtonElement>(null)
  const sheetClose = useRef<HTMLButtonElement>(null)
  const closeSheet = useCallback(() => {
    setSheetOpen(false)
    sheetToggle.current?.focus()
  }, [])
  useEffect(() => {
    if (!sheetOpen) return
    sheetClose.current?.focus()
    const onKey = (event: KeyboardEvent) => {
      // Popovers and the pin search handle their own Escape first.
      if (event.key === 'Escape' && !event.defaultPrevented) closeSheet()
    }
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  }, [sheetOpen, closeSheet])
  const ids = { legend: useId(), heading: useId() }
  const showLegend = hasLegend(map)
  const canEdit = scope.isDm

  return (
    <div className="flex flex-col gap-4">
      <WayBackLink map={map} from={from} scope={scope} />
      <header className="flex flex-wrap items-center gap-x-6 gap-y-3">
        <h1 className="min-w-0 flex-1 basis-64 font-serif text-2xl font-semibold md:text-3xl">{map.title}</h1>
        <div className="flex w-full flex-wrap items-center gap-2 sm:w-auto">
          {space && (allPins.length || allAreas.length) ? (
            <PinSearch
              pins={allPins}
              areas={allAreas}
              floorNames={floorNames}
              onChoose={choose}
              className="min-w-0 flex-1 sm:w-72 sm:flex-none"
            />
          ) : null}
          {canEdit ? (
            <Button asChild variant="secondary">
              <Link to="/maps/$mapId/edit" params={{ mapId: map.id }}>
                <Pencil aria-hidden />
                {t('edit')}
              </Link>
            </Button>
          ) : scope.viewingAs ? (
            // A DM previewing the map as a player: back to their own view, in the editor.
            <Button
              variant="secondary"
              onClick={() => {
                setViewAs(null)
                void navigate({ to: '/maps/$mapId/edit', params: { mapId: map.id } })
              }}
            >
              <Pencil aria-hidden />
              {t('editAsDm')}
            </Button>
          ) : null}
          {showLegend ? (
            <Button
              ref={sheetToggle}
              variant="secondary"
              className="lg:hidden"
              aria-expanded={sheetOpen}
              aria-controls={ids.legend}
              onClick={() => {
                if (sheetOpen) closeSheet()
                else setSheetOpen(true)
              }}
            >
              <Layers aria-hidden />
              {t('legend.open')}
            </Button>
          ) : null}
        </div>
      </header>
      {dm && dm.effectiveAudience.kind !== 'allPlayers' ? (
        <SealLabel audience={dm.audience} effective={dm.effectiveAudience} names={names} />
      ) : null}

      <div className="flex flex-col gap-6 lg:flex-row lg:items-start">
        <div className="min-w-0 flex-1">
          {space ? (
            <MapCanvas
              map={map}
              floorId={legend.floorId}
              overlayIds={legend.overlayIds}
              focus={viewer.focus}
              label={t('canvas', { title: map.title })}
              // `isolate` keeps Leaflet's stacking inside the map, below the header and sheets.
              className="isolate h-[calc(100dvh-16rem)] min-h-80 w-full overflow-hidden rounded-sm border border-line"
            >
              <CentreOn request={viewer.centre} space={space} />
              {areas.map((area) => (
                <MapArea
                  key={area.id}
                  area={area}
                  group={area.groupId ? groups.get(area.groupId) : undefined}
                  space={space}
                  highlighted={placeKey('area', area.id) === viewer.highlight}
                  sealed={isDm && isSealed(area)}
                  onActivate={onActivateArea}
                  onHover={canHover ? onHover : undefined}
                  stack={areaStack}
                />
              ))}
              {pins.map((pin) => (
                <PinMarker
                  key={pin.id}
                  pin={pin}
                  group={pin.groupId ? groups.get(pin.groupId) : undefined}
                  space={space}
                  highlighted={placeKey('pin', pin.id) === viewer.highlight}
                  sealed={isDm && isSealed(pin)}
                  onActivate={onActivatePin}
                  onHover={canHover ? onHover : undefined}
                />
              ))}
            </MapCanvas>
          ) : (
            <div className="flex min-h-64 flex-col items-center justify-center gap-3 rounded-sm border border-dashed border-line-strong p-8 text-center">
              <p className="font-serif text-read text-muted">{tm('noImage')}</p>
              {canEdit ? (
                <Link
                  to="/maps/$mapId/edit"
                  params={{ mapId: map.id }}
                  className="text-sm text-verdigris underline underline-offset-4"
                >
                  {t('uploadImage')}
                </Link>
              ) : null}
            </div>
          )}
        </div>
        {showLegend ? (
          <aside
            id={ids.legend}
            aria-labelledby={ids.heading}
            className={cn(
              sheetOpen
                ? 'fixed inset-x-0 bottom-0 z-40 max-h-[65dvh] overflow-y-auto rounded-t-md border-t border-line bg-surface p-4 shadow-popover'
                : 'hidden',
              'lg:static lg:block lg:max-h-none lg:w-72 lg:shrink-0 lg:overflow-visible lg:rounded-none lg:border-0 lg:bg-transparent lg:p-0 lg:shadow-none',
            )}
          >
            <div className="mb-3 flex items-center justify-between gap-2">
              <h2 id={ids.heading} className="text-sm font-medium">
                {t('legend.title')}
              </h2>
              <Button
                ref={sheetClose}
                variant="ghost"
                size="icon"
                className="size-8 lg:hidden"
                aria-label={t('legend.close')}
                onClick={closeSheet}
              >
                <X aria-hidden />
              </Button>
            </div>
            <MapLegend
              map={map}
              legend={legend}
              isDm={isDm}
              context={context}
              onFloor={setFloor}
              onOverlay={setOverlay}
              onGroup={setGroup}
            />
          </aside>
        ) : null}
      </div>

      {popover ? (
        <PartPopover
          key={popover.part.id}
          part={popover.part}
          anchor={popover.anchor}
          returnFocusTo={popover.focus}
          context={partContext(popover.part)}
          onClose={() => setPopover(null)}
        />
      ) : null}
      {hovered && canHover ? (
        <PartHoverCard
          key={hovered.part.id}
          part={hovered.part}
          element={hovered.element}
          onClose={() => setHovered(null)}
        />
      ) : null}
    </div>
  )
}

/**
 * Shows each place chosen in the search: centres on a pin, never zooming out to do it; fits an
 * area, zooming out as far as its box needs but never in past the native size (or the current
 * zoom, if that is closer).
 */
function CentreOn({ request, space }: { request: CentreRequest | null; space: MapSpace }) {
  const leaflet = useMap()
  const reduced = useMediaQuery('(prefers-reduced-motion: reduce)')
  // Read when a request comes in: a change of motion preference alone doesn't move the map.
  const animate = useRef(!reduced)
  useEffect(() => {
    animate.current = !reduced
  }, [reduced])
  useEffect(() => {
    if (!request) return
    const zoom = Math.max(leaflet.getZoom(), toLeafletZoom(space, 0))
    if ('box' in request) {
      leaflet.fitBounds(boxToBounds(space, request.box), {
        padding: [48, 48],
        maxZoom: zoom,
        animate: animate.current,
      })
    } else {
      leaflet.setView(toLatLng(space, request.x, request.y), zoom, { animate: animate.current })
    }
  }, [leaflet, request, space])
  return null
}

/** The way back (SPEC §8): to the map a drill-down came from, else the depicted page, else all maps. */
function WayBackLink({ map, from, scope }: { map: MapView; from: string | null; scope: ViewerScope }) {
  const { t } = useTranslation('mapViewer')
  const fromId = from && from !== map.id ? from : null
  // A map the viewer can't see answers 404 like a missing one: then there is no way back to it.
  const source = useQuery({ ...mapQuery(scope, fromId ?? ''), enabled: fromId !== null })
  // Holds the line while it loads, so the header doesn't jump.
  if (fromId && source.isPending) return <div className="h-6" />
  const back = wayBack(map, fromId && source.data ? { id: source.data.id, title: source.data.title } : null)
  const className =
    'inline-flex min-h-6 items-center gap-1.5 self-start text-sm text-muted hover:text-ink hover:underline [&_svg]:size-4'
  switch (back.kind) {
    case 'map':
      return (
        <Link {...back.href} className={className}>
          <ArrowLeft aria-hidden />
          {t('back.toTitle', { title: back.title })}
        </Link>
      )
    case 'page':
      return (
        <Link {...back.href} className={className}>
          <ArrowLeft aria-hidden />
          {t('back.toTitle', { title: back.title })}
        </Link>
      )
    case 'maps':
      return (
        <Link to="/maps" className={className}>
          <ArrowLeft aria-hidden />
          {t('back.allMaps')}
        </Link>
      )
  }
}
