import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'

import { describe, expect, it } from 'vitest'

// Read from disk: Vitest does not process CSS, so a `?raw` import would come back empty.
// Tests run with the web/ directory as the working directory.
const tokensCss = readFileSync(resolve(process.cwd(), 'src/styles/tokens.css'), 'utf8')

/** WCAG 2.x relative luminance of a #rrggbb colour. */
function luminance(hex: string): number {
  const channels = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255)
  const [r, g, b] = channels.map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4))
  return 0.2126 * (r ?? 0) + 0.7152 * (g ?? 0) + 0.0722 * (b ?? 0)
}

function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x)
  return ((hi ?? 0) + 0.05) / ((lo ?? 0) + 0.05)
}

function themeTokens(block: string): Record<string, string> {
  const tokens: Record<string, string> = {}
  for (const match of block.matchAll(/--([a-z-]+):\s*(#[0-9a-f]{6})\b/gi)) {
    const [, name, value] = match
    if (name && value) tokens[name] = value
  }
  return tokens
}

const [lightBlock = '', darkBlock = ''] = tokensCss.split("[data-theme='dark']")

describe.each([
  ['light', themeTokens(lightBlock)],
  ['dark', themeTokens(darkBlock)],
])('%s theme meets WCAG AA (docs/DESIGN.md)', (_theme, t) => {
  const pairs: [string, string, number][] = [
    ['ink', 'bg', 12],
    ['ink', 'surface', 12],
    ['muted', 'bg', 4.5],
    ['muted', 'surface', 4.5],
    ['wax', 'bg', 4.5],
    ['wax', 'surface', 4.5],
    ['verdigris', 'bg', 4.5],
    ['verdigris', 'surface', 4.5],
    ['on-ink', 'ink', 4.5],
    // Non-text contrast for control boundaries (WCAG 1.4.11).
    ['control-border', 'bg', 3],
    ['control-border', 'surface', 3],
  ]

  it.each(pairs)('%s on %s ≥ %s:1', (fg, bg, minimum) => {
    const foreground = t[fg]
    const background = t[bg]
    expect(foreground, fg).toBeDefined()
    expect(background, bg).toBeDefined()
    expect(contrast(foreground ?? '', background ?? '')).toBeGreaterThanOrEqual(minimum)
  })
})
