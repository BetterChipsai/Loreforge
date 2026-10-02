import { useQuery } from '@tanstack/react-query'
import { Link, useNavigate } from '@tanstack/react-router'
import { ArrowLeft, Layers, Pencil, X } from 'lucide-react'
import { useCallback, useEffect, useId, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useMap } from 'react-leaflet'

import { ApiRequestError } from '@/api/client'
import { mapQuery, type MapView, type PinView } from '@/api/maps'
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
import { MapCanvas } from '@/maps/MapCanvas'
import { mapSpace, type MapSpace, toLatLng, toLeafletZoom } from '@/maps/mapCoords'
import { PinMarker } from '@/maps/PinMarker'

import { floorsOf, hasLegend, visiblePins } from './legend'
import { MapLegend } from './MapLegend'
import { pinTarget, wayBack } from './navigation'
import { PinHoverCard, PinPopover } from './PinPopovers'
import { PinSearch } from './PinSearch'
import { useMapViewer, type CentreRequest } from './useMapViewer'
import { useMediaQuery } from './useMediaQuery'

const NO_PINS: readonly PinView[] = []

/**
 * A map for any viewer (SPEC §8, DESIGN.md "Map view"): `?pin=` opens centred on a pin, `?from=`
 * is the map a drill-down came from. Hidden and missing maps look the same (INV-4).
 */
export function MapViewerPage({
  mapId,
  pin,
  from,
}: {
  mapId: string
  pin: string | null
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
  return <MapViewer key={map.data.id} map={map.data} scope={scope} pinId={pin} from={from} />
}

interface AnchoredPin {
  pin: PinView
  element: HTMLElement
}

function MapViewer({
  map,
  scope,
  pinId,
  from,
}: {
  map: MapView
  scope: ViewerScope
  pinId: string | null
  from: string | null
}) {
  const { t } = useTranslation('mapViewer')
  const { t: tm } = useTranslation('maps')
  const navigate = useNavigate()
  // While a DM views as a player, the map comes without its DM block; `isDm` is false too.
  const dm = scope.isDm ? (map.dm ?? undefined) : undefined
  const isDm = Boolean(dm)
  const { names } = usePlayers(isDm)
  const viewer = useMapViewer(map, pinId)
  const { legend, setFloor, setOverlay, setGroup, choose } = viewer

  const space = useMemo(() => (map.image ? mapSpace(map.image) : null), [map.image])
  const groups = useMemo(() => new Map((map.groups ?? []).map((group) => [group.id, group])), [map.groups])
  const layers = map.layers
  const floorNames = useMemo(
    () => new Map(floorsOf({ layers }).map((floor) => [floor.id, floor.name])),
    [layers],
  )
  const allPins = map.pins ?? NO_PINS
  const pins = useMemo(
    () => visiblePins(allPins, legend.floorId, legend.groupIds, groups),
    [allPins, legend.floorId, legend.groupIds, groups],
  )

  // Handlers keep their identity, so hundreds of memoized pins don't redraw on every change.
  const [popover, setPopover] = useState<AnchoredPin | null>(null)
  const [hovered, setHovered] = useState<AnchoredPin | null>(null)
  const canHover = useMediaQuery('(hover: hover)')
  const mapId = map.id
  const onActivate = useCallback(
    (pin: PinView, element: HTMLElement) => {
      const target = pinTarget(pin, mapId)
      setHovered(null)
      if (target.kind === 'page') void navigate(target.href)
      else if (target.kind === 'map') void navigate(target.href)
      else setPopover({ pin, element })
    },
    [mapId, navigate],
  )
  const onHover = useCallback((pin: PinView, element: HTMLElement | null) => {
    if (!pin.linkPage) return
    setHovered((current) => (element ? { pin, element } : current?.pin.id === pin.id ? null : current))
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
  const pinContext = (pin: PinView): RichTextContext => ({
    mentions: map.mentions ?? [],
    ...(pin.dm
      ? {
          mentionStatus: new Map((pin.dm.mentions ?? []).map((mention) => [mention.pageId, mention.status])),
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
          {space && allPins.length ? (
            <PinSearch
              pins={allPins}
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
              {pins.map((pin) => (
                <PinMarker
                  key={pin.id}
                  pin={pin}
                  group={pin.groupId ? groups.get(pin.groupId) : undefined}
                  space={space}
                  highlighted={pin.id === viewer.highlightId}
                  sealed={isDm && Boolean(pin.dm) && pin.dm?.effectiveAudience.kind !== 'allPlayers'}
                  onActivate={onActivate}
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
        <PinPopover
          key={popover.pin.id}
          pin={popover.pin}
          element={popover.element}
          context={pinContext(popover.pin)}
          onClose={() => setPopover(null)}
        />
      ) : null}
      {hovered && canHover ? (
        <PinHoverCard
          key={hovered.pin.id}
          pin={hovered.pin}
          element={hovered.element}
          onClose={() => setHovered(null)}
        />
      ) : null}
    </div>
  )
}

/** Centres the map on each pin chosen in the search, never zooming out to do it. */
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
    leaflet.setView(toLatLng(space, request.x, request.y), zoom, { animate: animate.current })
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
