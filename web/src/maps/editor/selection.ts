/**
 * Which pins the DM has selected in the map editor (SPEC §8: multi-select for bulk changes), and
 * the one pin whose fields are open in the side panel. Kept free of React, so it is tested alone.
 */
export interface PinSelection {
  readonly ids: ReadonlySet<string>
  /** The pin whose fields the side panel shows; `null` shows the pin list (with bulk actions). */
  readonly open: string | null
}

export const EMPTY_SELECTION: PinSelection = { ids: new Set(), open: null }

/** A plain click on a pin, or "open" in the pin list: just this pin, with its fields open. */
export function selectOnly(id: string): PinSelection {
  return { ids: new Set([id]), open: id }
}

/**
 * A click on a pin. With Shift, Ctrl or Cmd held the pin joins the selection or leaves it; when one
 * pin is left, its fields open, as after a plain click.
 */
export function clickPin(selection: PinSelection, id: string, additive: boolean): PinSelection {
  if (!additive) return selectOnly(id)
  const ids = new Set(selection.ids)
  if (ids.has(id)) ids.delete(id)
  else ids.add(id)
  const [only] = ids
  return { ids, open: ids.size === 1 && only !== undefined ? only : null }
}

/** A checkbox in the pin list: adds or removes the pin, and stays in the list. */
export function checkPin(selection: PinSelection, id: string, checked: boolean): PinSelection {
  const ids = new Set(selection.ids)
  if (checked) ids.add(id)
  else ids.delete(id)
  return { ids, open: null }
}

/** Selects exactly these pins (the pin list's "Select all"), staying in the list. */
export function selectAll(ids: Iterable<string>): PinSelection {
  return { ids: new Set(ids), open: null }
}

/**
 * Drops pins that are gone (deleted, or moved off the floor being edited by a panel). Returns the
 * same object when nothing changed, so it can be derived on every render.
 */
export function prune(selection: PinSelection, exists: (id: string) => boolean): PinSelection {
  if ([...selection.ids].every(exists) && (selection.open === null || exists(selection.open))) {
    return selection
  }
  const ids = new Set([...selection.ids].filter(exists))
  const open = selection.open !== null && exists(selection.open) ? selection.open : null
  return ids.size === 0 ? EMPTY_SELECTION : { ids, open }
}

export function isEmpty(selection: PinSelection): boolean {
  return selection.ids.size === 0
}
