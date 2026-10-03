import { describe, expect, it } from 'vitest'

import { isSearchShortcut, shortcutAria } from './shortcut'

const plain = {
  key: 'k',
  ctrlKey: false,
  metaKey: false,
  altKey: false,
  shiftKey: false,
  repeat: false,
  isComposing: false,
  defaultPrevented: false,
}

describe('isSearchShortcut', () => {
  it('is Ctrl+K on other keyboards and Cmd+K on Apple keyboards', () => {
    expect(isSearchShortcut({ ...plain, ctrlKey: true }, false)).toBe(true)
    expect(isSearchShortcut({ ...plain, metaKey: true }, false)).toBe(false)
    expect(isSearchShortcut({ ...plain, metaKey: true }, true)).toBe(true)
    // Ctrl+K edits text on Apple systems; leave it alone there.
    expect(isSearchShortcut({ ...plain, ctrlKey: true }, true)).toBe(false)
  })

  it('accepts caps lock but not other keys or extra modifiers', () => {
    expect(isSearchShortcut({ ...plain, ctrlKey: true, key: 'K' }, false)).toBe(true)
    expect(isSearchShortcut({ ...plain, ctrlKey: true, key: 'j' }, false)).toBe(false)
    expect(isSearchShortcut({ ...plain, key: 'k' }, false)).toBe(false)
    expect(isSearchShortcut({ ...plain, ctrlKey: true, shiftKey: true }, false)).toBe(false)
    expect(isSearchShortcut({ ...plain, ctrlKey: true, altKey: true }, false)).toBe(false)
    expect(isSearchShortcut({ ...plain, ctrlKey: true, metaKey: true }, false)).toBe(false)
  })

  it('leaves handled keys, repeats and composition alone', () => {
    expect(isSearchShortcut({ ...plain, ctrlKey: true, defaultPrevented: true }, false)).toBe(false)
    expect(isSearchShortcut({ ...plain, ctrlKey: true, repeat: true }, false)).toBe(false)
    expect(isSearchShortcut({ ...plain, ctrlKey: true, isComposing: true }, false)).toBe(false)
  })

  it('names the shortcut for assistive technology', () => {
    expect(shortcutAria(false)).toBe('Control+K')
    expect(shortcutAria(true)).toBe('Meta+K')
  })
})
