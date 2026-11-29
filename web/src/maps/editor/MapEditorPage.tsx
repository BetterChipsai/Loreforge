import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import type { Map as LeafletMap } from 'leaflet'
import { Eye, MapPinPlus } from 'lucide-react'
import { Tabs } from 'radix-ui'
import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { ApiRequestError } from '@/api/client'
import {
  type AreaShape,
  type AreaView,
  createArea,
  createPin,
  mapChanged,
  mapHref,
  mapQuery,
  type MapView,
  type MapViewport,
  type PinView,
  updateArea,
  updatePin,
} from '@/api/maps'
import { usePlayers } from '@/api/users'
import { useViewerScope, type ViewerScope } from '@/api/viewer'
import { NotFound } from '@/components/NotFound'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ViewingAsNotice } from '@/components/ViewingAsNotice'
import { cn } from '@/lib/cn'
import { useErrorMessage } from '@/lib/errors'
import { useDocumentTitle } from '@/lib/useDocumentTitle'
import { parseAreaShape, shapeBox } from '@/maps/areaGeometry'
import { boxToBounds, mapSpace, toLatLng } from '@/maps/mapCoords'
import { type PlaceKey, placeKey, refKey } from '@/maps/places'

import { AreaPanel } from './AreaPanel'
import { BaseImage } from './BaseImage'
import { BulkPanel } from './BulkPanel'
import { useDrawing } from './drawing'
import { DrawingBar } from './DrawingBar'
import { EditorCanvas } from './EditorCanvas'
import {
  activeFloor,
  areasOn,
  defaultOverlayIds,
  findArea,
  findPin,
  floorsOf,
  isProcessing,
  pinsOn,
  viewportOf,
  withAreaShape,
  withPinMoved,
} from './editorModel'
import { LayerSwitcher } from './LayerSwitcher'
import { GroupsPanel } from './panels/GroupsPanel'
import { LayersPanel } from './panels/LayersPanel'
import { MapSettingsPanel } from './panels/MapSettingsPanel'
import { StillHiddenPanel } from './panels/StillHiddenPanel'
import { PartList } from './PartList'
import { PinPanel } from './PinPanel'
import { PreviewAsPlayer } from './PreviewAsPlayer'
import { SaveStatus } from './SaveStatus'
import {
  checkPlace,
  clickPlace,
  EMPTY_SELECTION,
  idsOf,
  isEmpty,
  openOf,
  type PlaceSelection,
  prune,
  selectAll,
  selectOnly,
} from './selection'
import { ToolSwitch } from './ToolSwitch'
import { UnsavedChangesGuard } from './UnsavedChangesGuard'
import { useMapWrites, useSerialWrite } from './writes'

/** How often the editor asks for a new image's progress while it is processed. */
const POLL_MS = 1000

const TABS = ['pins', 'map', 'layers', 'groups', 'hidden'] as const
type Tab = (typeof TABS)[number]

function isTab(value: string): value is Tab {
  return (TABS as readonly string[]).includes(value)
}

function prefersReducedMotion(): boolean {
  return window.matchMedia('(prefers-reduced-motion: reduce)').matches
}

/**
 * The DM's map editor (SPEC §8), at `/maps/$mapId/edit`. The map comes as the DM sees it (every
 * layer, group and pin, with their audiences); while a DM views as a player the editor is closed,
 * since the server refuses writes then.
 */
export function MapEditorPage({ mapId }: { mapId: string }) {
  const { t } = useTranslation('mapEditor')
  const { t: common } = useTranslation()
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const loaded = useQuery({
    ...mapQuery(scope, mapId),
    enabled: scope.isDm,
    // While a new image is processed, ask for its progress.
    refetchInterval: (query) => (isProcessing(query.state.data) ? POLL_MS : false),
  })
  useDocumentTitle(loaded.data ? t('documentTitle', { title: loaded.data.title }) : undefined)

  if (!scope.isDm) {
    return (
      <div className="flex flex-col gap-4">
        <ViewingAsNotice />
        <p>
          <Link {...mapHref(mapId)} className="text-sm underline underline-offset-4">
            {t('viewMap')}
          </Link>
        </p>
      </div>
    )
  }
  if (loaded.isPending) {
    return (
      <p role="status" className="text-muted">
        {common('common.loading')}
      </p>
    )
  }
  // A failed refetch keeps what was loaded, so the editor stays.
  if (loaded.isLoadingError) {
    if (loaded.error instanceof ApiRequestError && loaded.error.status === 404) return <NotFound />
    return <Alert tone="error">{toMessage(loaded.error).message}</Alert>
  }
  return (
    <UnsavedChangesGuard key={mapId}>
      <MapEditor map={loaded.data} scope={scope} />
    </UnsavedChangesGuard>
  )
}

function MapEditor({ map: cached, scope }: { map: MapView; scope: ViewerScope }) {
  const { t } = useTranslation('mapEditor')
  const { t: maps } = useTranslation('maps')
  const { t: common } = useTranslation()
  const queryClient = useQueryClient()
  const { players, names } = usePlayers(true)
  const writes = useMapWrites(scope)
  const { write, changed, announce, hold } = writes
  // The canvas's writes (new pins and areas, drags, reshapes) and the side panel's go through one
  // queue, in the order they were made: every reply is the whole map, so an older one landing last
  // would undo a newer change (a drag, then a typed coordinate) or drop a part just added.
  const canvasWrite = useSerialWrite(write)
  // The map as the editor shows it: the cached one (what the server last said) with the changes
  // still on their way held over it, so no read of the map puts them back meanwhile. This only
  // reads the cache; MapEditorPage's query fetches.
  const shown = useQuery({ ...mapQuery(scope, cached.id), enabled: false, select: writes.held })
  const map = shown.data ?? cached

  const [chosenFloor, setChosenFloor] = useState<string | null>(null)
  const floorId = activeFloor(map, chosenFloor)
  const [overlayChoice, setOverlayChoice] = useState<Set<string> | null>(null)
  const overlayIds = useMemo(() => overlayChoice ?? defaultOverlayIds(map), [overlayChoice, map])

  // Places that are gone (deleted here or by a panel) drop out of the selection.
  const [rawSelection, setSelection] = useState<PlaceSelection>(EMPTY_SELECTION)
  const placeKeys = useMemo(
    () =>
      new Set<PlaceKey>([
        ...(map.pins ?? []).map((pin) => placeKey('pin', pin.id)),
        ...(map.areas ?? []).map((area) => placeKey('area', area.id)),
      ]),
    [map.pins, map.areas],
  )
  const selection = useMemo(() => prune(rawSelection, (key) => placeKeys.has(key)), [rawSelection, placeKeys])
  const [tab, setTab] = useState<Tab>('pins')
  const [panelFocus, setPanelFocus] = useState<{ key: PlaceKey; target: 'label' | 'heading' } | null>(null)
  const clearPanelFocus = useCallback(() => setPanelFocus(null), [])

  const root = useRef<HTMLDivElement>(null)
  // The pin panel or the bulk actions: what closes with the selection.
  const selectionArea = useRef<HTMLDivElement>(null)
  const listHeading = useRef<HTMLHeadingElement>(null)
  // Set when the selection closes with focus in it: focus then moves to the pin list's heading.
  const focusList = useRef(false)
  useEffect(() => {
    if (focusList.current && listHeading.current) {
      focusList.current = false
      listHeading.current.focus()
    }
  })

  const leaflet = useRef<LeafletMap | null>(null)
  const onLeaflet = useCallback((instance: LeafletMap | null) => {
    leaflet.current = instance
  }, [])
  const image = map.image
  // Keyed on the numbers, not the image object every reply replaces.
  const width = image?.width
  const height = image?.height
  const nativeZoom = image?.nativeZoom
  const space = useMemo(
    () =>
      width !== undefined && height !== undefined && nativeZoom !== undefined
        ? mapSpace({ width, height, nativeZoom })
        : null,
    [width, height, nativeZoom],
  )

  /** Closes the pin panel (or the bulk actions). */
  const closeSelection = useCallback((options: { focusList?: boolean } = {}) => {
    const focusInside = selectionArea.current?.contains(document.activeElement) ?? false
    if (options.focusList || focusInside) focusList.current = true
    setSelection(EMPTY_SELECTION)
  }, [])

  // When a new image is done, maps lists and pages show its thumbnail, and the status line says so.
  // The cache gets the map as the server sent it, never with what is held over it.
  const processing = isProcessing(cached)
  const wasProcessing = useRef(processing)
  useEffect(() => {
    if (wasProcessing.current && !processing) {
      mapChanged(queryClient, scope, cached)
      const failed = cached.dm?.pendingImage?.status === 'failed'
      if (!failed) announce({ kind: 'saved', message: t('status.imageReady') })
    }
    wasProcessing.current = processing
  }, [processing, cached, queryClient, scope, announce, t])

  const currentView = useCallback((): MapViewport | null => {
    const instance = leaflet.current
    if (!instance || !image) return null
    const centre = instance.getCenter()
    return viewportOf(mapSpace(image), centre.lat, centre.lng, instance.getZoom())
  }, [image])

  const addPin = useCallback(
    (x: number, y: number) => {
      void (async () => {
        const result = await canvasWrite(
          () =>
            createPin(map.id, {
              x: Math.round(x),
              y: Math.round(y),
              label: t('pins.newPin'),
              ...(floorId ? { floorId } : {}),
            }),
          (reply) => reply.map,
          t('status.pinAdded'),
        )
        if (!result.ok) return
        const key = placeKey('pin', result.reply.id)
        // On the floor it was added to, should another one have been chosen meanwhile.
        setChosenFloor(floorId ?? null)
        setSelection(selectOnly(key))
        setTab('pins')
        setPanelFocus({ key, target: 'label' })
      })()
    },
    [map.id, floorId, canvasWrite, t],
  )

  // A finished shape becomes a new area on the floor being edited, DM-only (no audience is sent,
  // INV-6). Only once it is created does the draft go, and the pin tool come back: a refused
  // create keeps the shape on the map to try again. It opens on the floor it was drawn on, should
  // another one have been chosen meanwhile.
  const addArea = useCallback(
    async (shape: AreaShape) => {
      const result = await canvasWrite(
        () =>
          createArea(map.id, {
            shape,
            label: t('areas.newArea'),
            ...(floorId ? { floorId } : {}),
          }),
        (reply) => reply.map,
        t('status.areaAdded'),
      )
      if (!result.ok) {
        announce({ kind: 'error', message: t('status.areaAddFailed', { reason: result.error.message }) })
        return false
      }
      const key = placeKey('area', result.reply.id)
      setChosenFloor(floorId ?? null)
      setSelection(selectOnly(key))
      setTab('pins')
      setPanelFocus({ key, target: 'label' })
      return true
    },
    [map.id, floorId, canvasWrite, announce, t],
  )
  const drawing = useDrawing({ space, onShape: addArea })
  const { dispatch: draw, toPin } = drawing
  const helpIds = { instructions: useId(), keys: useId() }
  const tools = useRef<HTMLDivElement>(null)
  const drawingBar = useRef<HTMLDivElement>(null)

  // Esc first drops the shape being drawn (not while it is being created: that can't be taken
  // back), then clears the selection, then goes back to the pin tool, and focus with it if it was
  // on the drawing bar, which goes; never when it is meant for a text field (or a dialog, which
  // lives outside).
  const hasSelection = !isEmpty(selection)
  const escape = useRef({ drawing, hasSelection, closeSelection })
  useLayoutEffect(() => {
    escape.current = { drawing, hasSelection, closeSelection }
  })
  useEffect(() => {
    const element = root.current
    if (!element) return
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented) return
      const target = event.target
      if (
        target instanceof HTMLElement &&
        (target.isContentEditable ||
          target.matches('input:not([type=checkbox]):not([type=radio]), textarea, select'))
      ) {
        return
      }
      const now = escape.current
      if ((now.drawing.draft?.points.length ?? 0) > 0) {
        event.preventDefault()
        if (!now.drawing.busy) now.drawing.dispatch({ type: 'cancel' })
      } else if (now.hasSelection) now.closeSelection()
      else if (now.drawing.tool !== 'pin') {
        const inBar = drawingBar.current?.contains(document.activeElement) ?? false
        now.drawing.choose('pin')
        // The Pin tool, the first one.
        if (inBar) tools.current?.querySelector<HTMLInputElement>('input[type="radio"]')?.focus()
      }
    }
    element.addEventListener('keydown', onKey)
    return () => element.removeEventListener('keydown', onKey)
  }, [])

  const placePointInCentre = () => {
    const view = currentView()
    if (view) draw({ type: 'click', point: { x: view.x, y: view.y }, detail: 1 })
  }

  const addPinInCentre = () => {
    const view = currentView()
    if (view) addPin(view.x, view.y)
  }

  // A drag shows the pin at its new place at once, held there until the server answers, so a read
  // of the map meanwhile doesn't put it back. If the server refuses, it goes back where it was.
  const movePin = useCallback(
    (pin: PinView, x: number, y: number) => {
      const release = hold((current) => withPinMoved(current, pin.id, x, y))
      void (async () => {
        try {
          const result = await canvasWrite(
            () => updatePin(pin.id, { x, y }),
            (reply) => reply,
          )
          if (!result.ok) {
            announce({ kind: 'error', message: t('status.moveFailed', { reason: result.error.message }) })
          }
        } finally {
          release()
        }
      })()
    },
    [hold, canvasWrite, announce, t],
  )

  // An area reshaped on the map (a handle or its label dragged) shows its new shape at once, held
  // there until the server answers, as a dragged pin. A shape the server would refuse (its corners
  // dragged onto one line, say) isn't sent: it goes back as it was at once.
  const reshapeArea = useCallback(
    async (area: AreaView, shape: AreaShape) => {
      if (!space || !parseAreaShape(shape, space)) {
        announce({
          kind: 'error',
          message: t('status.reshapeFailed', { reason: common('errors.invalid_shape') }),
        })
        return
      }
      const release = hold((current) => withAreaShape(current, area.id, shape))
      try {
        const result = await canvasWrite(
          () => updateArea(area.id, { shape }),
          (reply) => reply,
        )
        if (!result.ok) {
          announce({ kind: 'error', message: t('status.reshapeFailed', { reason: result.error.message }) })
        }
      } finally {
        release()
      }
    },
    [space, hold, canvasWrite, announce, t, common],
  )

  // From the keyboard, a pin opened on its own takes focus to its panel (past every other marker).
  const activate = useCallback((pin: PinView, additive: boolean, keyboard: boolean) => {
    const key = placeKey('pin', pin.id)
    setSelection((current) => clickPlace(current, key, additive))
    setTab('pins')
    if (keyboard && !additive) setPanelFocus({ key, target: 'heading' })
  }, [])

  // An area's label chip, as a pin. Opened alone, it is edited with the pin tool, whose handles
  // are on the map (a shape tool's clicks would draw); a shape with points set is kept, with its
  // tool, and the area opens without handles.
  const activateArea = useCallback(
    (area: AreaView, additive: boolean, keyboard: boolean) => {
      const key = placeKey('area', area.id)
      setSelection((current) => clickPlace(current, key, additive))
      setTab('pins')
      if (!additive) toPin()
      if (keyboard && !additive) setPanelFocus({ key, target: 'heading' })
    },
    [toPin],
  )

  // A shape being drawn belongs to the floor it was begun on.
  const switchFloor = (id: string | null) => {
    setChosenFloor(id)
    setSelection(EMPTY_SELECTION)
    draw({ type: 'cancel' })
  }

  // A pin or area moved to another floor in its panel: the canvas follows it there.
  const followFloor = (id: string | null) => {
    if (id !== floorId) draw({ type: 'cancel' })
    setChosenFloor(id)
  }

  /** Opens a pin from the "Still hidden" list: on its floor, centred, with its fields. */
  const selectPin = useCallback(
    (id: string) => {
      const pin = findPin(map, id)
      if (!pin) return
      if ((pin.floorId ?? null) !== floorId) draw({ type: 'cancel' })
      setChosenFloor(pin.floorId ?? null)
      const key = placeKey('pin', id)
      setSelection(selectOnly(key))
      setTab('pins')
      setPanelFocus({ key, target: 'heading' })
      const instance = leaflet.current
      if (instance && image) {
        instance.panTo(toLatLng(mapSpace(image), pin.x, pin.y), { animate: !prefersReducedMotion() })
      }
    },
    [map, image, floorId, draw],
  )

  /** Opens an area from the "Still hidden" list: on its floor, fitted into view, with its fields. */
  const selectArea = useCallback(
    (id: string) => {
      const area = findArea(map, id)
      if (!area) return
      if ((area.floorId ?? null) !== floorId) draw({ type: 'cancel' })
      toPin()
      setChosenFloor(area.floorId ?? null)
      const key = placeKey('area', id)
      setSelection(selectOnly(key))
      setTab('pins')
      setPanelFocus({ key, target: 'heading' })
      const instance = leaflet.current
      if (instance && space) {
        // Never closer than it is now: a small area isn't blown up, a large one fits.
        instance.fitBounds(boxToBounds(space, shapeBox(area.shape)), {
          padding: [32, 32],
          maxZoom: instance.getZoom(),
          animate: !prefersReducedMotion(),
        })
      }
    },
    [map, space, floorId, draw, toPin],
  )

  const floors = floorsOf(map)
  const floorName = floors.find((floor) => floor.id === floorId)?.name ?? map.baseLabel ?? maps('baseLabel')
  const openPinId = openOf(selection, 'pin')
  const openPin = openPinId !== null ? findPin(map, openPinId) : undefined
  const openAreaId = openOf(selection, 'area')
  const openArea = openAreaId !== null ? findArea(map, openAreaId) : undefined
  const selectedPinIds = new Set(idsOf(selection, 'pin'))
  const selectedPins = (map.pins ?? []).filter((pin) => selectedPinIds.has(pin.id))
  const selectedAreaIds = new Set(idsOf(selection, 'area'))
  const selectedAreas = (map.areas ?? []).filter((area) => selectedAreaIds.has(area.id))

  const pinsTab = !image ? (
    <p className="text-sm text-muted">{t('places.noImage')}</p>
  ) : openArea ? (
    <div ref={selectionArea}>
      <AreaPanel
        key={openArea.id}
        map={map}
        area={openArea}
        scope={scope}
        players={players}
        names={names}
        write={canvasWrite}
        hold={hold}
        focus={panelFocus?.key === placeKey('area', openArea.id) ? panelFocus.target : null}
        onFocused={clearPanelFocus}
        onClose={() => closeSelection({ focusList: true })}
        onDeleted={() => closeSelection({ focusList: true })}
        onFloorChanged={followFloor}
      />
    </div>
  ) : openPin ? (
    <div ref={selectionArea}>
      <PinPanel
        key={openPin.id}
        map={map}
        pin={openPin}
        scope={scope}
        players={players}
        names={names}
        write={canvasWrite}
        focus={panelFocus?.key === placeKey('pin', openPin.id) ? panelFocus.target : null}
        onFocused={clearPanelFocus}
        onClose={() => closeSelection({ focusList: true })}
        onDeleted={() => closeSelection({ focusList: true })}
        onFloorChanged={followFloor}
      />
    </div>
  ) : (
    <div className="flex flex-col gap-5">
      {selectedPins.length + selectedAreas.length > 0 ? (
        <div ref={selectionArea}>
          <BulkPanel
            map={map}
            pins={selectedPins}
            areas={selectedAreas}
            players={players}
            write={canvasWrite}
            onClear={() => closeSelection({ focusList: true })}
          />
        </div>
      ) : null}
      <PartList
        pins={pinsOn(map, floorId)}
        areas={areasOn(map, floorId)}
        groups={map.groups ?? []}
        floorName={floorName}
        selection={selection}
        headingRef={listHeading}
        onOpen={(place) => {
          const key = refKey(place)
          if (place.kind === 'area') toPin()
          setSelection(selectOnly(key))
          setPanelFocus({ key, target: 'heading' })
        }}
        onCheck={(key, checked) => setSelection((current) => checkPlace(current, key, checked))}
        onSelectAll={(keys) => setSelection(selectAll(keys))}
      />
    </div>
  )

  const tabClass =
    'min-h-8 rounded-t-sm border-b-2 border-transparent px-3 py-1.5 text-sm text-muted hover:text-ink data-[state=active]:border-verdigris data-[state=active]:font-medium data-[state=active]:text-ink'

  return (
    <div ref={root} className="flex flex-col gap-6">
      <header className="flex flex-wrap items-start justify-between gap-x-6 gap-y-3">
        <div className="min-w-0">
          <p className="text-sm text-muted">
            {t('editing')} · {map.universe.name}
          </p>
          <h1 className="font-serif text-2xl font-semibold break-words md:text-3xl">{map.title}</h1>
        </div>
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          <SaveStatus state={writes.state} />
          <PreviewAsPlayer mapId={map.id} players={players} />
          <Button asChild variant="primary" size="sm">
            <Link {...mapHref(map.id)}>
              <Eye aria-hidden />
              {t('viewMap')}
            </Link>
          </Button>
        </div>
      </header>

      <div className="grid gap-6 xl:grid-cols-[minmax(0,1fr)_24rem]">
        <div className="flex min-w-0 flex-col gap-3">
          {image ? (
            <>
              <div className="flex flex-wrap items-start justify-between gap-3">
                <LayerSwitcher
                  map={map}
                  floorId={floorId}
                  onFloor={switchFloor}
                  overlayIds={overlayIds}
                  onOverlays={setOverlayChoice}
                />
                <div ref={tools} className="ml-auto flex flex-wrap items-center gap-3">
                  <ToolSwitch value={drawing.tool} onChange={drawing.choose} />
                  {/* Only for pins, yet keeping its place: choosing a tool never moves the map. */}
                  <Button
                    variant="secondary"
                    size="sm"
                    className={cn(drawing.tool !== 'pin' && 'invisible')}
                    disabled={drawing.tool !== 'pin'}
                    aria-hidden={drawing.tool !== 'pin' || undefined}
                    onClick={addPinInCentre}
                  >
                    <MapPinPlus aria-hidden />
                    {t('canvas.addPin')}
                  </Button>
                </div>
              </div>
              <EditorCanvas
                map={map}
                floorId={floorId}
                overlayIds={overlayIds}
                selection={selection}
                label={t('canvas.label', { title: map.title })}
                tool={drawing.tool}
                draft={drawing.draft}
                onMapClick={addPin}
                onDraw={draw}
                onActivate={activate}
                onActivateArea={activateArea}
                onMove={movePin}
                onReshape={reshapeArea}
                onLeaflet={onLeaflet}
                drawingHelp={`${helpIds.instructions} ${helpIds.keys}`}
                className="h-[60vh] min-h-72 overflow-hidden rounded-sm border border-line xl:h-[calc(100dvh-18rem)]"
              />
              {/* Under the map, in place of the hint: choosing a tool never moves the map. The map
                  itself is described by what it says, and every button has a key there. */}
              <div ref={drawingBar}>
                <DrawingBar
                  draft={drawing.draft}
                  hint={t('canvas.hint')}
                  busy={drawing.busy}
                  refusal={drawing.refusal}
                  refusals={drawing.refusals}
                  ids={helpIds}
                  onPlaceCentre={placePointInCentre}
                  onDraw={draw}
                />
              </div>
            </>
          ) : null}
          <BaseImage map={map} scope={scope} announce={announce} />
        </div>

        <div className="flex min-w-0 flex-col xl:sticky xl:top-20 xl:max-h-[calc(100dvh-6rem)] xl:self-start xl:overflow-y-auto">
          <Tabs.Root value={tab} onValueChange={(value) => isTab(value) && setTab(value)}>
            <Tabs.List aria-label={t('tabs.label')} className="flex flex-wrap gap-1 border-b border-line">
              {TABS.map((key) => (
                <Tabs.Trigger key={key} value={key} className={tabClass}>
                  {t(`tabs.${key}`)}
                </Tabs.Trigger>
              ))}
            </Tabs.List>
            <Tabs.Content value="pins" className="px-1 pt-4 pb-1">
              {pinsTab}
            </Tabs.Content>
            <Tabs.Content value="map" className="px-1 pt-4 pb-1">
              <MapSettingsPanel map={map} onChanged={changed} currentView={currentView} />
            </Tabs.Content>
            {/* Kept mounted (hidden) on other tabs: an upload under way, and why it was refused,
                must still show when the DM comes back. */}
            <Tabs.Content value="layers" forceMount hidden={tab !== 'layers'} className="px-1 pt-4 pb-1">
              <LayersPanel map={map} onChanged={changed} />
            </Tabs.Content>
            <Tabs.Content value="groups" className="px-1 pt-4 pb-1">
              <GroupsPanel map={map} onChanged={changed} />
            </Tabs.Content>
            <Tabs.Content value="hidden" className="px-1 pt-4 pb-1">
              <StillHiddenPanel
                map={map}
                onChanged={changed}
                onSelectPin={selectPin}
                onSelectArea={selectArea}
              />
            </Tabs.Content>
          </Tabs.Root>
        </div>
      </div>
    </div>
  )
}
