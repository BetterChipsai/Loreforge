export type SuggestionMode = 'checks' | 'knowledge'

/** Text the DM highlighted on the page. */
export interface CapturedSelection {
  text: string
  /** The top-level block of the page's text the selection ends in, if it ends there. */
  blockIndex: number | undefined
}

/**
 * The index of the top-level block of a rendered document (`root`'s children) that holds `node`,
 * or `undefined` when `node` is outside `root`.
 */
export function blockIndexOf(root: Element | null | undefined, node: Node | null): number | undefined {
  if (!root || !node) return undefined
  let current: Node | null = node
  while (current && current.parentNode !== root) current = current.parentNode
  if (!current) return undefined
  const index = Array.prototype.indexOf.call(root.children, current)
  return index >= 0 ? index : undefined
}
