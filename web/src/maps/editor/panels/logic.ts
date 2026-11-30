import type { JSONContent } from '@tiptap/core'

import type { LayerView, MapScale, MapView, UpdateMapRequest } from '@/api/maps'

/** How often the map is read again while a layer image is being processed. */
export const POLL_MS = 1500

/** How long typing must pause before the settings save themselves (as in the page editor). */
export const AUTOSAVE_MS = 1200

/** How long arrow keys may pause on a colour or icon before it is saved. */
export const CHOICE_MS = 400

/**
 * The order after moving `id` one step up (`-1`) or down (`1`) among the ids `alike` accepts
 * (floors among floors, say), or `null` when it is already at that end.
 */
export function moved(
  ids: readonly string[],
  id: string,
  step: -1 | 1,
  alike: (other: string) => boolean = () => true,
): string[] | null {
  const from = ids.indexOf(id)
  if (from < 0) return null
  let to = from + step
  while (to >= 0 && to < ids.length && !alike(ids[to] ?? '')) to += step
  const other = ids[to]
  if (other === undefined) return null
  const next = [...ids]
  next[from] = other
  next[to] = id
  return next
}

/** Whether a layer image is still being processed (the map is read again until it isn't). */
export function layerProcessing(map: MapView): boolean {
  return (map.layers ?? []).some((layer) => layer.dm?.pendingImage?.status === 'processing')
}

/** The pins standing on a floor (deleting the floor deletes them too). */
export function pinsOnFloor(map: MapView, layer: LayerView): number {
  if (layer.kind !== 'floor') return 0
  return (map.pins ?? []).filter((pin) => pin.floorId === layer.id).length
}

/** The pins in a group (they stay, ungrouped, when it is deleted). */
export function pinsInGroup(map: MapView, groupId: string): number {
  return (map.pins ?? []).filter((pin) => pin.groupId === groupId).length
}

/** The areas lying on a floor (deleting the floor deletes them too). */
export function areasOnFloor(map: MapView, layer: LayerView): number {
  if (layer.kind !== 'floor') return 0
  return (map.areas ?? []).filter((area) => area.floorId === layer.id).length
}

/** The areas in a group (they stay, ungrouped, when it is deleted). */
export function areasInGroup(map: MapView, groupId: string): number {
  return (map.areas ?? []).filter((area) => area.groupId === groupId).length
}

/** A decimal typed with a point or a comma ("0.5", "0,5"), or `null`. */
export function parseDecimal(text: string): number | null {
  const normalized = text.trim().replace(',', '.')
  if (!/^(\d+\.?\d*|\.\d+)$/.test(normalized)) return null
  const value = Number(normalized)
  return Number.isFinite(value) ? value : null
}

/** The scale as typed: a distance per base-image pixel and its unit. */
export interface ScaleDraft {
  distance: string
  unit: string
}

export function scaleDraftOf(scale: MapScale | null | undefined): ScaleDraft {
  return scale ? { distance: String(scale.distance), unit: scale.unit } : { distance: '', unit: '' }
}

/**
 * The scale to save: `null` when both fields are empty (no scale), `undefined` when what was
 * typed isn't one yet. Mirrors the server's rule (a distance above zero, a unit of 1–20
 * characters on one line); the server's answer decides.
 */
export function scaleOf(draft: ScaleDraft): MapScale | null | undefined {
  const distanceText = draft.distance.trim()
  const unit = draft.unit.trim()
  if (!distanceText && !unit) return null
  const distance = parseDecimal(distanceText)
  if (distance === null || distance <= 0 || distance >= 1e9) return undefined
  if (!unit || [...unit].length > 20 || /[\r\n]/.test(unit)) return undefined
  return { distance, unit }
}

/** What the settings panel types into: everything that saves after a pause. */
export interface TextDraft {
  title: string
  baseLabel: string
  description: JSONContent
  scale: ScaleDraft
}

export const EMPTY_DOC: JSONContent = { type: 'doc', content: [{ type: 'paragraph' }] }

export function textDraftOf(map: MapView): TextDraft {
  return {
    title: map.title,
    baseLabel: map.baseLabel ?? '',
    description: map.description ?? EMPTY_DOC,
    scale: scaleDraftOf(map.scale),
  }
}

function sameDoc(a: JSONContent, b: JSONContent): boolean {
  return JSON.stringify(a) === JSON.stringify(b)
}

function sameScale(a: ScaleDraft, b: ScaleDraft): boolean {
  return a.distance === b.distance && a.unit === b.unit
}

/**
 * Only what changed since the last save, and only what can be saved: a blank title or a
 * half-typed scale waits until it is complete (the fields say why).
 */
export function textChanges(saved: TextDraft, current: TextDraft): UpdateMapRequest {
  const patch: UpdateMapRequest = {}
  if (current.title !== saved.title && current.title.trim()) patch.title = current.title
  if (current.baseLabel !== saved.baseLabel)
    patch.baseLabel = current.baseLabel.trim() ? current.baseLabel : null
  if (!sameDoc(current.description, saved.description)) patch.description = current.description
  if (!sameScale(current.scale, saved.scale)) {
    const scale = scaleOf(current.scale)
    if (scale !== undefined) patch.scale = scale
  }
  return patch
}

/** The last saved draft after `patch`, made from `sent`, went through. */
export function afterSave(saved: TextDraft, sent: TextDraft, patch: UpdateMapRequest): TextDraft {
  return {
    title: 'title' in patch ? sent.title : saved.title,
    baseLabel: 'baseLabel' in patch ? sent.baseLabel : saved.baseLabel,
    description: 'description' in patch ? sent.description : saved.description,
    scale: 'scale' in patch ? sent.scale : saved.scale,
  }
}

/** Whether anything typed differs from what was saved, saveable or not. */
export function textDirty(saved: TextDraft, current: TextDraft): boolean {
  return (
    current.title !== saved.title ||
    current.baseLabel !== saved.baseLabel ||
    !sameDoc(current.description, saved.description) ||
    !sameScale(current.scale, saved.scale)
  )
}

/** Opacity as the slider shows it: whole percent. */
export function opacityPercent(opacity: number): number {
  return Math.round(Math.min(Math.max(opacity, 0), 1) * 100)
}
