import { parsePlaceKey, type PlaceKey, type PlaceKind } from '@/maps/places'

/**
 * What the DM has selected in the map editor (SPEC §8: multi-select for bulk changes), and the one
 * place whose fields are open in the side panel. Pins and areas share one selection, keyed by
 * `PlaceKey` (`pin:<id>`, `area:<id>`, ADR-135), so their ids never meet. Kept free of React, so it
 * is tested alone.
 */
export interface PlaceSelection {
  readonly ids: ReadonlySet<PlaceKey>
  /** The place whose fields the side panel shows; `null` shows the list (with bulk actions). */
  readonly open: PlaceKey | null
}

export const EMPTY_SELECTION: PlaceSelection = { ids: new Set(), open: null }

/** A plain click on a place, or "open" in the list: just this place, with its fields open. */
export function selectOnly(key: PlaceKey): PlaceSelection {
  return { ids: new Set([key]), open: key }
}

/**
 * A click on a place. With Shift, Ctrl or Cmd held the place joins the selection or leaves it; when
 * one is left, its fields open, as after a plain click.
 */
export function clickPlace(selection: PlaceSelection, key: PlaceKey, additive: boolean): PlaceSelection {
  if (!additive) return selectOnly(key)
  const ids = new Set(selection.ids)
  if (ids.has(key)) ids.delete(key)
  else ids.add(key)
  const [only] = ids
  return { ids, open: ids.size === 1 && only !== undefined ? only : null }
}

/** A checkbox in the list: adds or removes the place, and stays in the list. */
export function checkPlace(selection: PlaceSelection, key: PlaceKey, checked: boolean): PlaceSelection {
  const ids = new Set(selection.ids)
  if (checked) ids.add(key)
  else ids.delete(key)
  return { ids, open: null }
}

/** Selects exactly these places (the list's "Select all"), staying in the list. */
export function selectAll(keys: Iterable<PlaceKey>): PlaceSelection {
  return { ids: new Set(keys), open: null }
}

/**
 * Drops places that are gone (deleted, or moved off the floor being edited by a panel). Returns the
 * same object when nothing changed, so it can be derived on every render.
 */
export function prune(selection: PlaceSelection, exists: (key: PlaceKey) => boolean): PlaceSelection {
  if ([...selection.ids].every(exists) && (selection.open === null || exists(selection.open))) {
    return selection
  }
  const ids = new Set([...selection.ids].filter(exists))
  const open = selection.open !== null && exists(selection.open) ? selection.open : null
  return ids.size === 0 ? EMPTY_SELECTION : { ids, open }
}

export function isEmpty(selection: PlaceSelection): boolean {
  return selection.ids.size === 0
}

/** The ids of the selected places of one kind, in the order they were selected. */
export function idsOf(selection: PlaceSelection, kind: PlaceKind): string[] {
  const ids: string[] = []
  for (const key of selection.ids) {
    const place = parsePlaceKey(key)
    if (place?.kind === kind) ids.push(place.id)
  }
  return ids
}

/** The id of the open place when it is of this kind, otherwise `null`. */
export function openOf(selection: PlaceSelection, kind: PlaceKind): string | null {
  const place = selection.open === null ? null : parsePlaceKey(selection.open)
  return place?.kind === kind ? place.id : null
}
