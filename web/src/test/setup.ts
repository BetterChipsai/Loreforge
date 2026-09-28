import '@testing-library/jest-dom/vitest'

import { cleanup } from '@testing-library/react'
import { afterEach } from 'vitest'

// Without Vitest globals, Testing Library cannot register its automatic cleanup.
afterEach(() => cleanup())

// jsdom lacks matchMedia; default to a light, non-reduced-motion environment.
if (!window.matchMedia) {
  window.matchMedia = (query: string): MediaQueryList => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
    addListener: () => undefined,
    removeListener: () => undefined,
    dispatchEvent: () => false,
  })
}

// jsdom logs "not implemented" for scrolling; the router restores scroll on navigation.
window.scrollTo = () => undefined
