/** Apple keyboards use Cmd (⌘) where others use Ctrl. */
export function isApplePlatform(): boolean {
  if (typeof navigator === 'undefined') return false
  const hinted = (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData?.platform
  return /mac|iphone|ipad|ipod/i.test(hinted ?? navigator.userAgent)
}

type ShortcutEvent = Pick<
  KeyboardEvent,
  'key' | 'ctrlKey' | 'metaKey' | 'altKey' | 'shiftKey' | 'repeat' | 'isComposing' | 'defaultPrevented'
>

/**
 * Ctrl+K (Cmd+K on Apple keyboards) opens the search palette (SPEC §7). Keys something else has
 * already handled, held-down repeats and input-method composition are left alone.
 */
export function isSearchShortcut(event: ShortcutEvent, apple: boolean): boolean {
  if (event.defaultPrevented || event.repeat || event.isComposing) return false
  if (event.altKey || event.shiftKey) return false
  const modifier = apple ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey
  return modifier && event.key.toLowerCase() === 'k'
}

/** The `aria-keyshortcuts` value for the shortcut. */
export function shortcutAria(apple: boolean): string {
  return apple ? 'Meta+K' : 'Control+K'
}
