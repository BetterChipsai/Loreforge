import type { LayerView, MapView, PinGroupView, PinView } from '@/api/maps'

/** What the legend decides on for a pin or an area: its floor and its group. */
type Placed = Pick<PinView, 'floorId' | 'groupId'>

/** What the legend has switched on (SPEC §8: floor, overlay and group toggles). */
export interface LegendState {
  /** The floor shown instead of the base image; `null` shows the base. */
  floorId: string | null
  overlayIds: ReadonlySet<string>
  groupIds: ReadonlySet<string>
}

/** Whether the map has a description with anything in it. */
export function hasDescription(map: MapView): boolean {
  const content = map.description?.content
  return Array.isArray(content) && content.length > 0
}

/** Whether the legend has anything to show: layers or groups to switch, a description or a scale. */
export function hasLegend(map: MapView): boolean {
  return Boolean(map.layers?.length || map.groups?.length || hasDescription(map) || map.scale)
}

export function floorsOf(map: Pick<MapView, 'layers'>): LayerView[] {
  return (map.layers ?? []).filter((layer) => layer.kind === 'floor')
}

export function overlaysOf(map: Pick<MapView, 'layers'>): LayerView[] {
  return (map.layers ?? []).filter((layer) => layer.kind === 'overlay')
}

/**
 * The legend when the map opens: the first floor marked "on by default" (else the base image),
 * the overlays and groups marked so. A layer without an image can't be shown, so it never
 * starts out chosen.
 */
export function initialLegend(map: MapView): LegendState {
  const floor = floorsOf(map).find((layer) => layer.defaultOn && layer.image)
  return {
    floorId: floor?.id ?? null,
    overlayIds: new Set(
      overlaysOf(map)
        .filter((layer) => layer.defaultOn && layer.image)
        .map((layer) => layer.id),
    ),
    groupIds: new Set((map.groups ?? []).filter((group) => group.defaultOn).map((group) => group.id)),
  }
}

/** The floor actually shown: the chosen one while the map still has it, else the base. */
export function activeFloor(map: MapView, state: LegendState): string | null {
  return state.floorId && floorsOf(map).some((layer) => layer.id === state.floorId) ? state.floorId : null
}

/** A copy of `set` with `id` switched on or off. */
export function toggled(set: ReadonlySet<string>, id: string, on: boolean): ReadonlySet<string> {
  const next = new Set(set)
  if (on) next.add(id)
  else next.delete(id)
  return next
}

/**
 * The pins or areas drawn for the legend's choice: those on the shown floor (or on the base image
 * when no floor is chosen) whose group is switched on. A group's toggle covers its pins and its
 * areas alike (ADR-134). Parts without a group always show, and so do parts of a group the legend
 * doesn't list, since nothing could switch them on.
 */
export function visibleParts<T extends Placed>(
  parts: readonly T[],
  floorId: string | null,
  groupIds: ReadonlySet<string>,
  groups: ReadonlyMap<string, PinGroupView>,
): T[] {
  return parts.filter(
    (part) =>
      (part.floorId ?? null) === floorId &&
      (!part.groupId || !groups.has(part.groupId) || groupIds.has(part.groupId)),
  )
}

/** The legend switched so that a pin or an area shows: its floor chosen and its group on. */
export function showingPart(state: LegendState, part: Placed): LegendState {
  return {
    ...state,
    floorId: part.floorId ?? null,
    groupIds: part.groupId ? toggled(state.groupIds, part.groupId, true) : state.groupIds,
  }
}
