import { mkdirSync, writeFileSync } from 'node:fs'
import { dirname, resolve } from 'node:path'

import { type APIRequestContext, expect, test } from '@playwright/test'

// SPEC §12 M8: on seeded data (5,000 pages, 10 players, 3 maps with 500 pins each, and since
// ADR-134 40 areas each), page views answer in under 100 ms at the 95th percentile, and the map
// stays smooth. Run by `cargo xtask perf`.

const PASSWORD = process.env.PERF_PASSWORD ?? 'correct horse battery staple'
const REPORT = process.env.PERF_REPORT ?? resolve(import.meta.dirname, '../../target/perf/report.json')
const VIEWS = 300
const WARM_UP = 20
const PAGE_VIEW_P95_MS = 100
const FRAME_P95_MS = 50

type Stats = { count: number; p50: number; p95: number; max: number }

function stats(samples: number[]): Stats {
  const sorted = [...samples].sort((a, b) => a - b)
  const at = (q: number) => sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))] ?? 0
  const round = (ms: number) => Math.round(ms * 10) / 10
  return { count: sorted.length, p50: round(at(0.5)), p95: round(at(0.95)), max: round(sorted.at(-1) ?? 0) }
}

async function signIn(api: APIRequestContext, username: string, origin: string) {
  const response = await api.post('/api/v1/auth/login', {
    data: { username, password: PASSWORD },
    headers: { Origin: origin },
  })
  expect(response.ok(), `${username} signs in: ${await response.text()}`).toBe(true)
}

async function timed(api: APIRequestContext, uri: string): Promise<number> {
  const start = performance.now()
  const response = await api.get(uri)
  await response.body()
  const elapsed = performance.now() - start
  expect(response.status(), uri).toBe(200)
  return elapsed
}

const report: Record<string, unknown> = {}

test.afterAll(() => {
  mkdirSync(dirname(REPORT), { recursive: true })
  writeFileSync(REPORT, JSON.stringify(report, null, 2))
})

test('page views answer in under 100 ms at the 95th percentile', async ({ playwright, baseURL }) => {
  const origin = new URL(String(baseURL)).origin
  const results: Record<string, Record<string, Stats>> = {}
  for (const username of ['gamemaster', 'player01', 'player02']) {
    const api = await playwright.request.newContext({ baseURL })
    await signIn(api, username, origin)
    const universes = (await (await api.get('/api/v1/universes')).json()) as { id: string }[]
    const universe = universes[0]!.id
    const pages = (await (await api.get(`/api/v1/universes/${universe}/pages`)).json()) as { id: string }[]
    expect(pages.length, `${username} sees pages`).toBeGreaterThan(1_000)
    const step = Math.max(1, Math.floor(pages.length / (VIEWS + WARM_UP)))
    const picked = pages.filter((_, index) => index % step === 0).slice(0, VIEWS + WARM_UP)

    const views: number[] = []
    for (const [index, page] of picked.entries()) {
      const elapsed = await timed(api, `/api/v1/pages/${page.id}`)
      if (index >= WARM_UP) views.push(elapsed)
    }
    const others = async (uri: string) => {
      const samples: number[] = []
      for (let n = 0; n < 20; n += 1) samples.push(await timed(api, uri))
      return stats(samples)
    }
    results[username] = {
      pageView: stats(views),
      home: await others('/api/v1/home'),
      tree: await others(`/api/v1/universes/${universe}/tree`),
      searchTitles: await others('/api/v1/search?q=amber&mode=titles'),
      searchFull: await others('/api/v1/search?q=lantern%20harbor&mode=full'),
    }
    await api.dispose()
  }
  report.requests = results
  for (const [username, result] of Object.entries(results)) {
    expect(result.pageView!.p95, `p95 page view for ${username}`).toBeLessThan(PAGE_VIEW_P95_MS)
  }
})

test('the map with 500 pins and 40 areas pans and zooms smoothly', async ({ page, context, baseURL }) => {
  const origin = new URL(String(baseURL)).origin
  await signIn(context.request, 'player01', origin)
  const universes = (await (await context.request.get('/api/v1/universes')).json()) as { id: string }[]
  const maps = (await (await context.request.get(`/api/v1/universes/${universes[0]!.id}/maps`)).json()) as {
    id: string
  }[]
  const map = maps[0]!.id
  // Every group the player sees is on when the map opens and the areas lie on the base image, so
  // each area the server sends is drawn: as an SVG path, its label chip a marker but not a pin.
  const { areas: sent = [] } = (await (await context.request.get(`/api/v1/maps/${map}`)).json()) as {
    areas?: unknown[]
  }
  await page.goto(`/maps/${map}`)
  const pins = page.locator('.lf-pin-icon')
  await expect(pins.first()).toBeVisible({ timeout: 30_000 })
  const visiblePins = await pins.count()
  const visibleAreas = await page.locator('path.lf-area').count()

  const trace = resolve(dirname(REPORT), 'map-trace.zip')
  await context.tracing.start({ screenshots: true, snapshots: false })
  await page.evaluate(() => {
    const frames: number[] = []
    let last = performance.now()
    const tick = (now: number) => {
      frames.push(now - last)
      last = now
      ;(window as unknown as { perfFrames: number[] }).perfFrames = frames
      requestAnimationFrame(tick)
    }
    requestAnimationFrame(tick)
  })

  const box = (await page.locator('.leaflet-container').boundingBox())!
  const centre = { x: box.x + box.width / 2, y: box.y + box.height / 2 }
  for (let round = 0; round < 3; round += 1) {
    await page.mouse.move(centre.x, centre.y)
    for (const delta of [-240, -240, 480, 480, -240]) {
      await page.mouse.wheel(0, delta)
      await page.waitForTimeout(250)
    }
    for (const [dx, dy] of [
      [300, 0],
      [0, 200],
      [-300, 0],
      [0, -200],
    ] as const) {
      await page.mouse.move(centre.x, centre.y)
      await page.mouse.down()
      await page.mouse.move(centre.x + dx, centre.y + dy, { steps: 20 })
      await page.mouse.up()
      await page.waitForTimeout(100)
    }
  }
  await page.waitForTimeout(500)
  const frames = await page.evaluate(() =>
    (window as unknown as { perfFrames: number[] }).perfFrames.slice(1),
  )
  await context.tracing.stop({ path: trace })

  const frameStats = stats(frames)
  const longFrames = frames.filter((ms) => ms > 50).length
  report.map = { visiblePins, visibleAreas, frames: frameStats, longFrames, trace }
  expect(visiblePins).toBeGreaterThan(50)
  // 40 areas per map (ADR-131), of which the player sees some.
  expect(sent.length).toBeGreaterThan(0)
  expect(sent.length).toBeLessThanOrEqual(40)
  expect(visibleAreas).toBe(sent.length)
  expect(frameStats.p95, 'p95 frame time while panning and zooming').toBeLessThan(FRAME_P95_MS)
})
