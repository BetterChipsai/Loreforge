import AxeBuilder from '@axe-core/playwright'
import { test as base, expect, type Page } from '@playwright/test'

declare global {
  interface Window {
    __cspViolations?: string[]
  }
}

/**
 * Records Content-Security-Policy violations on a page. Returns a function that yields everything
 * recorded so far. The CSP is part of the product (ADR-032), so a blocked style or script is a bug
 * even when nothing looks broken.
 */
export async function watchCsp(page: Page): Promise<() => Promise<string[]>> {
  await page.addInitScript(() => {
    window.__cspViolations = []
    document.addEventListener('securitypolicyviolation', (event) => {
      window.__cspViolations?.push(`${event.violatedDirective}: ${event.blockedURI || 'inline'}`)
    })
  })
  const consoleViolations: string[] = []
  page.on('console', (message) => {
    if (message.type() === 'error' && /Content Security Policy/i.test(message.text())) {
      consoleViolations.push(message.text())
    }
  })
  return async () => {
    const reported = page.isClosed()
      ? []
      : await page.evaluate(() => window.__cspViolations ?? []).catch(() => [])
    return [...reported, ...consoleViolations]
  }
}

/** Every test fails if its page reports a CSP violation. */
export const test = base.extend<{ cspGuard: void }>({
  cspGuard: [
    async ({ page }, use) => {
      const violations = await watchCsp(page)
      await use()
      expect(await violations(), 'Content-Security-Policy violations').toEqual([])
    },
    { auto: true },
  ],
})

export { expect }

export const PASSWORD = 'correct horse battery staple'

/** Fails on serious or critical WCAG 2.2 A/AA violations (SPEC §10 quality floor). */
export async function expectAccessible(page: Page) {
  // Audit the settled page: mid-transition opacity blends colours and skews contrast results.
  // Only finite animations are waited for: a spinner never finishes and never changes a colour.
  await page.evaluate(async () => {
    const finite = document
      .getAnimations()
      .filter((animation) => animation.effect?.getComputedTiming().iterations !== Infinity)
    await Promise.all(finite.map((animation) => animation.finished))
  })
  const results = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
    .analyze()
  const serious = results.violations
    .filter((violation) => violation.impact === 'serious' || violation.impact === 'critical')
    .map(
      (violation) =>
        `${violation.id}: ${violation.help} (${violation.nodes.length} nodes: ${violation.nodes
          .slice(0, 3)
          .map((node) => node.target.join(' '))
          .join(', ')})`,
    )
  expect(serious, 'accessibility violations').toEqual([])
}
