import { crc32, deflateSync } from 'node:zlib'

import type { APIRequestContext, Page } from '@playwright/test'

import { expect, expectAccessible, test, watchCsp } from './fixtures'
import { invitePlayer } from './players'

/** A PNG of `width` × `height` pixels whose colors depend on `seed`. */
function png(width: number, height: number, seed: number): Buffer {
  const row = width * 3 + 1
  const raw = Buffer.alloc(row * height)
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const at = y * row + 1 + x * 3
      raw[at] = (seed * 37 + (x >> 3)) & 255
      raw[at + 1] = (120 + (y >> 2)) & 255
      raw[at + 2] = ((x >> 5) * 7 + seed * 11) & 255
    }
  }
  const chunk = (type: string, data: Buffer) => {
    const length = Buffer.alloc(4)
    length.writeUInt32BE(data.length)
    const body = Buffer.concat([Buffer.from(type, 'ascii'), data])
    const checksum = Buffer.alloc(4)
    checksum.writeUInt32BE(crc32(body))
    return Buffer.concat([length, body, checksum])
  }
  const header = Buffer.alloc(13)
  header.writeUInt32BE(width, 0)
  header.writeUInt32BE(height, 4)
  header[8] = 8 // bit depth
  header[9] = 2 // truecolor
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', header),
    chunk('IDAT', deflateSync(raw)),
    chunk('IEND', Buffer.alloc(0)),
  ])
}

interface MapJson {
  image?: { id: string }
  layers?: { id: string; image?: { id: string } }[]
  pins?: { id: string; label: string; linkPage?: { id: string }; dm?: { audience: { kind: string } } }[]
  areas?: {
    id: string
    label: string
    shape: { kind: string; points?: { x: number; y: number }[] }
    linkPage?: { id: string }
    dm?: { audience: { kind: string } }
  }[]
}

/**
 * The API bodies a page receives, to check that none names what its viewer can't see. Only
 * requests that finished: a body a navigation cut off never arrives, and waiting for it would hang.
 */
function collectBodies(page: Page): Promise<string>[] {
  const bodies: Promise<string>[] = []
  page.on('requestfinished', (request) => {
    const url = request.url()
    if (url.includes('/api/') && !url.includes('/map-images/')) {
      bodies.push(
        request
          .response()
          .then((response) => response?.text() ?? '')
          .catch(() => ''),
      )
    }
  })
  return bodies
}

/** Uploads an image to a map or layer through the API and waits until it is processed. */
async function uploadImage(
  api: APIRequestContext,
  origin: string,
  path: string,
  mapId: string,
  ready: (map: MapJson) => boolean,
  buffer: Buffer,
) {
  const response = await api.put(`/api/v1/${path}`, {
    multipart: { file: { name: 'map.png', mimeType: 'image/png', buffer } },
    headers: { Origin: origin },
  })
  expect(response.status(), await response.text()).toBe(202)
  await expect
    .poll(async () => ready((await (await api.get(`/api/v1/maps/${mapId}`)).json()) as MapJson), {
      timeout: 60_000,
    })
    .toBe(true)
}

// SPEC §12 M6 done-criterion: the DM uploads a map and adds a pin linked to a player-visible Site
// plus a DM-only pin; the player sees only the first, and clicking it opens the Site page; a pin
// linked to a hidden page shows only its own label; tiles of hidden maps and layers return 404.
// Areas: `?area=` highlights a visible area alone and a hidden one not at all; the fill and the
// label chip open the linked page.
test('players see only their pins and areas, and tiles of hidden maps and layers are missing', async ({
  page,
  browser,
}, testInfo) => {
  test.setTimeout(240_000)
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const api = page.request
  const post = async (url: string, data: unknown) => {
    const response = await api.post(url, { data, headers: { Origin: origin } })
    expect(response.ok(), await response.text()).toBe(true)
    return (await response.json()) as { id: string }
  }
  const mapTitle = `The Vale ${run}`
  const siteTitle = `Emberfall ${run}`

  const mira = await invitePlayer(api, browser, testInfo, origin, `mira-m6-${run}`, `Mira ${run}`)
  const universe = await post('/api/v1/universes', {
    name: `Vale ${run}`,
    audience: { kind: 'allPlayers' },
  })
  const site = await post('/api/v1/pages', {
    universeId: universe.id,
    kind: 'site',
    title: siteTitle,
    audience: { kind: 'allPlayers' },
  })
  const vault = await post('/api/v1/pages', {
    universeId: universe.id,
    kind: 'site',
    title: `Hidden vault ${run}`,
  })

  // The DM creates the map from the universe's maps list. The universe page remembers the universe
  // once it has loaded; until then "Maps" would list the first universe by name, which other tests'
  // DM-only universes may be.
  await page.goto(`/u/${universe.id}`)
  await expect(page.getByRole('heading', { level: 1, name: `Vale ${run}` })).toBeVisible()
  await expect.poll(() => page.evaluate(() => localStorage.getItem('loreforge.universe'))).toBe(universe.id)
  await page.goto('/maps')
  await expect(page.getByText(`The maps of Vale ${run}`)).toBeVisible()
  await page.getByRole('button', { name: 'New map' }).click()
  const dialog = page.getByRole('dialog', { name: 'Create a map' })
  await dialog.getByLabel('Title', { exact: true }).fill(mapTitle)
  await dialog.getByRole('button', { name: 'Create map' }).click()
  await expect(page).toHaveURL(/\/maps\/[^/]+\/edit/)
  const mapId = page.url().split('/maps/')[1]?.split('/')[0] ?? ''

  // A 5000 × 300 image: larger than 4096 px, so it is served as tiles.
  await page
    .getByLabel('Map image file', { exact: true })
    .setInputFiles({ name: 'vale.png', mimeType: 'image/png', buffer: png(5000, 300, 3) })
  await expect(page.getByRole('region', { name: `${mapTitle}, being edited` })).toBeVisible({
    timeout: 60_000,
  })

  // A pin in the middle, linked to the Site and shown to all players.
  await page.getByRole('button', { name: 'Add pin in the centre' }).click()
  const label = page.getByLabel('Label', { exact: true })
  await expect(label).toBeFocused()
  await label.fill(siteTitle)
  await label.press('Enter')
  await page.getByRole('group', { name: 'Opens' }).getByLabel('A page', { exact: true }).check()
  await page.getByLabel('Linked page', { exact: true }).fill(siteTitle)
  await page
    .getByRole('list', { name: 'Linked page' })
    .getByRole('button', { name: new RegExp(`^${siteTitle}`) })
    .click()
  await page.getByRole('group', { name: 'Who can see this pin' }).getByLabel('All players').check()
  await expect
    .poll(async () => {
      const map = (await (await api.get(`/api/v1/maps/${mapId}`)).json()) as MapJson
      const pin = map.pins?.find((candidate) => candidate.label === siteTitle)
      return pin?.linkPage?.id === site.id && pin.dm?.audience.kind === 'allPlayers'
    })
    .toBe(true)
  await expectAccessible(page)

  // A DM-only pin, and an open pin linked to a page players can't see.
  await post(`/api/v1/maps/${mapId}/pins`, { x: 300, y: 80, label: `Smugglers cove ${run}` })
  await post(`/api/v1/maps/${mapId}/pins`, {
    x: 900,
    y: 120,
    label: `Old ruin ${run}`,
    link: { page: vault.id },
    audience: { kind: 'allPlayers' },
    description: {
      type: 'doc',
      content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Crumbling walls.' }] }],
    },
  })
  // An area linked to the Site and shown to all players, and a DM-only one (ADR-134). They are made
  // through the API here; drawing them is the editor's test.
  const groveTitle = `Glimmer grove ${run}`
  const grove = await post(`/api/v1/maps/${mapId}/areas`, {
    shape: {
      kind: 'polygon',
      points: [
        { x: 3600, y: 30 },
        { x: 4400, y: 30 },
        { x: 4400, y: 270 },
        { x: 3700, y: 270 },
        { x: 3600, y: 200 },
      ],
    },
    label: groveTitle,
    link: { page: site.id },
    audience: { kind: 'allPlayers' },
  })
  const glade = await post(`/api/v1/maps/${mapId}/areas`, {
    shape: { kind: 'circle', x: 1600, y: 150, radius: 100 },
    label: `Hidden glade ${run}`,
  })
  // A DM-only overlay with a tiled image, and the map published.
  const overlay = (await post(`/api/v1/maps/${mapId}/layers`, { kind: 'overlay', name: `Borders ${run}` })).id
  await uploadImage(
    api,
    origin,
    `map-layers/${overlay}/image`,
    mapId,
    (map) => Boolean(map.layers?.find((layer) => layer.id === overlay)?.image),
    png(4200, 40, 4),
  )
  const published = await api.patch(`/api/v1/maps/${mapId}`, {
    data: { audience: { kind: 'allPlayers' } },
    headers: { Origin: origin },
  })
  expect(published.ok()).toBe(true)
  const dmView = (await (await api.get(`/api/v1/maps/${mapId}`)).json()) as MapJson
  const baseImage = dmView.image?.id ?? ''
  const overlayImage = dmView.layers?.find((layer) => layer.id === overlay)?.image?.id ?? ''

  // A second map that stays DM-only.
  const secret = await post('/api/v1/maps', { universeId: universe.id, title: `Under the Vale ${run}` })
  await uploadImage(
    api,
    origin,
    `maps/${secret.id}/image`,
    secret.id,
    (map) => Boolean(map.image),
    png(4200, 40, 5),
  )
  const secretImage = ((await (await api.get(`/api/v1/maps/${secret.id}`)).json()) as MapJson).image?.id ?? ''
  // The site lists both maps, the DM-only one second (ADR-136). Only now: a map the list names must
  // exist.
  const siteVersion = (
    (await (await api.get(`/api/v1/pages/${site.id}`)).json()) as { dm: { version: number } }
  ).dm.version
  const listed = await api.patch(`/api/v1/pages/${site.id}`, {
    data: {
      version: siteVersion,
      sheet: { kind: 'site', quickFacts: { mainMap: { value: [mapId, secret.id] } } },
    },
    headers: { Origin: origin },
  })
  expect(listed.ok(), await listed.text()).toBe(true)

  // Mira sees the map with the open pins only.
  const miraPage = await mira.context.newPage()
  const miraCsp = await watchCsp(miraPage)
  const bodies = collectBodies(miraPage)
  await miraPage.goto(`/maps/${mapId}`)
  const canvas = miraPage.getByRole('region', { name: `Map: ${mapTitle}` })
  await expect(canvas.getByRole('button', { name: siteTitle })).toBeVisible()
  await expect(canvas.getByRole('button', { name: `Old ruin ${run}` })).toBeVisible()
  await expect(miraPage.getByText(`Smugglers cove ${run}`)).toHaveCount(0)
  await expect(miraPage.getByText(`Borders ${run}`)).toHaveCount(0)
  await expectAccessible(miraPage)

  // A pin linked to a hidden page shows only its own label and description, and leads nowhere.
  const ruinPin = canvas.getByRole('button', { name: `Old ruin ${run}` })
  await ruinPin.click()
  await expect(miraPage.getByText('Crumbling walls.')).toBeVisible()
  await expect(miraPage).toHaveURL(new RegExp(`/maps/${mapId}`))
  await miraPage.keyboard.press('Escape')
  await expect(miraPage.getByText('Crumbling walls.')).toBeHidden()
  // Focus goes back to the pin that opened it.
  await expect(ruinPin).toBeFocused()

  // The pin linked to the Site opens it, from the keyboard too.
  const sitePin = canvas.getByRole('button', { name: siteTitle })
  await sitePin.focus()
  await miraPage.keyboard.press('Enter')
  await expect(miraPage).toHaveURL(new RegExp(`/p/${site.id}`))
  await expect(miraPage.getByRole('heading', { level: 1, name: siteTitle })).toBeVisible()

  // The site's maps field shows Mira the open map alone, opening on the site's area there (an
  // area before a pin); the DM-only map isn't listed at all (ADR-136, INV-4).
  const facts = miraPage.getByRole('complementary', { name: 'Site facts' })
  await expect(facts.getByRole('link', { name: mapTitle })).toHaveAttribute(
    'href',
    `/maps/${mapId}?area=${grove.id}`,
  )
  await expect(facts.getByRole('link')).toHaveCount(1)
  await expect(miraPage.getByText(`Under the Vale ${run}`)).toHaveCount(0)
  // "Show on map" in the header leads there too (ADR-138).
  const showOnMap = miraPage.getByRole('article').locator('header').getByRole('link', { name: 'Show on map' })
  await expect(showOnMap).toHaveAccessibleDescription(`on ${mapTitle}`)
  await expectAccessible(miraPage)

  // It fits the map to the area Mira can see and highlights it alone (ADR-135).
  await showOnMap.click()
  await expect(miraPage).toHaveURL(new RegExp(`/maps/${mapId}\\?area=${grove.id}$`))
  const groveChip = canvas.getByRole('button', { name: `${groveTitle}, area` })
  await expect(groveChip).toBeVisible()
  const areaPaths = canvas.locator('path.lf-area')
  await expect(areaPaths).toHaveCount(1)
  await expect(canvas.locator('path.lf-area--highlighted')).toHaveCount(1)
  await expect(canvas.locator('.lf-area-label--highlighted')).toHaveCount(1)
  await expectAccessible(miraPage)
  // A click on its fill opens the Site. The label chip lies over the middle, so click near the
  // lower left corner, inside the cut-off edge.
  const box = await areaPaths.boundingBox()
  expect(box).not.toBeNull()
  await areaPaths.click({ position: { x: (box?.width ?? 0) * 0.12, y: (box?.height ?? 0) * 0.8 } })
  await expect(miraPage).toHaveURL(new RegExp(`/p/${site.id}`))

  // A hidden area's id in `?area=` highlights nothing, just as an unknown one would (INV-4).
  await miraPage.goto(`/maps/${mapId}?area=${glade.id}`)
  await expect(groveChip).toBeVisible()
  await expect(areaPaths).toHaveCount(1)
  await expect(canvas.locator('.lf-area--highlighted, .lf-area-label--highlighted')).toHaveCount(0)
  await expect(miraPage.getByText(`Hidden glade ${run}`)).toHaveCount(0)
  // Enter on the area's label chip opens the Site too.
  await groveChip.focus()
  await miraPage.keyboard.press('Enter')
  await expect(miraPage).toHaveURL(new RegExp(`/p/${site.id}`))

  // Tiles: the open map's load; the DM-only map's and the DM-only overlay's are missing.
  const tile = (image: string) => `/api/v1/map-images/${image}/tiles/0/0/0`
  const request = mira.context.request
  expect((await request.get(tile(baseImage))).status()).toBe(200)
  const missing = await request.get(tile(crypto.randomUUID()))
  for (const hidden of [secretImage, overlayImage]) {
    const response = await request.get(tile(hidden))
    expect(response.status()).toBe(404)
    expect(await response.text()).toBe(await missing.text())
    expect((await request.get(`/api/v1/map-images/${hidden}/thumb`)).status()).toBe(404)
  }
  expect((await request.get(`/api/v1/maps/${secret.id}`)).status()).toBe(404)

  // Nothing Mira's browser received names what she can't see; what she can see is there, so the
  // bodies were read.
  const texts = await Promise.all(bodies)
  expect(texts.some((text) => text.includes(grove.id))).toBe(true)
  for (const text of texts) {
    for (const hidden of [
      `Smugglers cove ${run}`,
      `Hidden vault ${run}`,
      vault.id,
      `Under the Vale ${run}`,
      secret.id,
      overlay,
      `Hidden glade ${run}`,
      glade.id,
    ]) {
      expect(text).not.toContain(hidden)
    }
  }
  expect(await miraCsp(), 'Content-Security-Policy violations').toEqual([])
  await mira.context.close()
})

// The editor half of ADR-135: the DM draws a polygon with the mouse and a circle from the keyboard,
// links the polygon to a region and shows it to all players, and changes it with a handle. The
// player sees only the polygon, whose fill and label chip both open the region; nothing she
// receives names the DM-only circle.
test('the DM draws areas in the editor, and players see only theirs', async ({ page, browser }, testInfo) => {
  test.setTimeout(240_000)
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const api = page.request
  const post = async (url: string, data: unknown) => {
    const response = await api.post(url, { data, headers: { Origin: origin } })
    expect(response.ok(), await response.text()).toBe(true)
    return (await response.json()) as { id: string }
  }
  const readMap = async (id: string) => (await (await api.get(`/api/v1/maps/${id}`)).json()) as MapJson
  const mapTitle = `The Reach ${run}`
  const regionTitle = `Emberreach ${run}`
  const circleTitle = `Witchwood ${run}`

  // Named to sort after the other tests' players, so audience lists elsewhere keep their order.
  const wren = await invitePlayer(api, browser, testInfo, origin, `wren-areas-${run}`, `Wren ${run}`)
  const universe = await post('/api/v1/universes', { name: `Reach ${run}`, audience: { kind: 'allPlayers' } })
  const region = await post('/api/v1/pages', {
    universeId: universe.id,
    kind: 'region',
    title: regionTitle,
    audience: { kind: 'allPlayers' },
  })
  const map = await post('/api/v1/maps', { universeId: universe.id, title: mapTitle })
  // Small enough to be served whole.
  await uploadImage(
    api,
    origin,
    `maps/${map.id}/image`,
    map.id,
    (view) => Boolean(view.image),
    png(1600, 1000, 6),
  )
  const published = await api.patch(`/api/v1/maps/${map.id}`, {
    data: { audience: { kind: 'allPlayers' } },
    headers: { Origin: origin },
  })
  expect(published.ok()).toBe(true)

  await page.goto(`/maps/${map.id}/edit`)
  const editor = page.getByRole('region', { name: `${mapTitle}, being edited` })
  await expect(editor).toBeVisible()
  const image = editor.locator('img.leaflet-image-layer')
  await expect(image).toBeVisible()
  /** A point of the map image, by fractions of its size, with the map scrolled into view first. */
  const at = async (fx: number, fy: number) => {
    await editor.scrollIntoViewIfNeeded()
    const box = await image.boundingBox()
    if (!box) throw new Error('the map image has no box')
    return { x: box.x + box.width * fx, y: box.y + box.height * fy }
  }
  const tool = (name: string) => page.getByRole('radio', { name, exact: true })

  // A polygon, with the mouse: four corners, then "Finish shape".
  await tool('Polygon').check()
  for (const [fx, fy] of [
    [0.3, 0.3],
    [0.6, 0.3],
    [0.6, 0.7],
    [0.3, 0.7],
  ] as const) {
    const point = await at(fx, fy)
    await page.mouse.click(point.x, point.y)
  }
  await expect(page.getByText('4 corners set.', { exact: false })).toBeVisible()
  await page.getByRole('button', { name: 'Finish shape' }).click()
  const label = page.getByLabel('Label', { exact: true })
  await expect(label).toBeFocused()
  await expect(tool('Pin')).toBeChecked()
  await label.fill(regionTitle)
  await label.press('Enter')
  // Linked to the region and shown to all players.
  await page.getByRole('group', { name: 'Opens' }).getByLabel('A page', { exact: true }).check()
  await page.getByLabel('Linked page', { exact: true }).fill(regionTitle)
  await page
    .getByRole('list', { name: 'Linked page' })
    .getByRole('button', { name: new RegExp(`^${regionTitle}`) })
    .click()
  await page.getByRole('group', { name: 'Who can see this area' }).getByLabel('All players').check()
  await expect
    .poll(async () => {
      const area = (await readMap(map.id)).areas?.find((candidate) => candidate.label === regionTitle)
      return area?.linkPage?.id === region.id && area.dm?.audience.kind === 'allPlayers'
    })
    .toBe(true)
  const polygon = (await readMap(map.id)).areas?.find((candidate) => candidate.label === regionTitle)
  expect(polygon?.shape.kind).toBe('polygon')
  expect(polygon?.shape.points).toHaveLength(4)
  const before = polygon?.shape.points?.[0]

  // The open area's handles: its first corner dragged a little further out.
  const corner = editor.locator('.lf-handle-icon--vertex').first()
  await editor.scrollIntoViewIfNeeded()
  const handle = await corner.boundingBox()
  if (!handle) throw new Error('no corner handle')
  const from = { x: handle.x + handle.width / 2, y: handle.y + handle.height / 2 }
  await page.mouse.move(from.x, from.y)
  await page.mouse.down()
  await page.mouse.move(from.x - 30, from.y - 20, { steps: 6 })
  await page.mouse.up()
  await expect
    .poll(async () => {
      const area = (await readMap(map.id)).areas?.find((candidate) => candidate.id === polygon?.id)
      const moved = area?.shape.points?.[0]
      return Boolean(before && moved && moved.x < before.x && moved.y < before.y)
    })
    .toBe(true)

  // A circle from the keyboard: the centre at the cross in the middle, the map moved with the
  // arrow keys, then the edge at the cross again.
  await tool('Pin').focus()
  await page.keyboard.press('ArrowRight')
  await page.keyboard.press('ArrowRight')
  await page.keyboard.press('ArrowRight')
  await expect(tool('Circle')).toBeChecked()
  await page.getByRole('button', { name: 'Place a point in the centre' }).press('Enter')
  await expect(page.getByText('Click where the edge goes.')).toBeVisible()
  const surface = editor.locator('.leaflet-container')
  await surface.focus()
  await page.keyboard.press('ArrowRight')
  await page.keyboard.press('ArrowRight')
  // Leaflet pans in an animation; the point goes where the cross is once it has stopped.
  await page.waitForTimeout(500)
  await page.keyboard.press(' ')
  await expect(label).toBeFocused()
  await label.fill(circleTitle)
  await label.press('Enter')
  await expect
    .poll(
      async () =>
        (await readMap(map.id)).areas?.find((candidate) => candidate.label === circleTitle)?.shape.kind,
    )
    .toBe('circle')
  const circle = (await readMap(map.id)).areas?.find((candidate) => candidate.label === circleTitle)
  // DM-only, as every new area (INV-6).
  expect(circle?.dm?.audience.kind).toBe('dm')

  // The drawing tools on screen, with a shape begun, pass axe. "Cancel shape" from the keyboard
  // drops it and keeps focus, though there is nothing left to cancel then.
  await tool('Rectangle').check()
  const start = await at(0.8, 0.2)
  await page.mouse.click(start.x, start.y)
  await expect(page.getByText('Click the opposite corner.')).toBeVisible()
  await expectAccessible(page)
  const cancel = page.getByRole('button', { name: 'Cancel shape' })
  await cancel.focus()
  await page.keyboard.press('Enter')
  await expect(page.getByText('Click the map to set one corner.')).toBeVisible()
  await expect(cancel).toHaveAttribute('aria-disabled', 'true')
  await expect(cancel).toBeFocused()
  // Esc drops a shape begun again first, then closes the area, then goes back to the pin tool.
  // (Focusing the button may have scrolled the page: the point is found again.)
  const again = await at(0.8, 0.2)
  await page.mouse.click(again.x, again.y)
  await expect(page.getByText('Click the opposite corner.')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByText('Click the map to set one corner.')).toBeVisible()
  await expect(page.getByRole('heading', { name: 'Edit area' })).toBeVisible()
  await expect(tool('Rectangle')).toBeChecked()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('heading', { name: 'Edit area' })).toBeHidden()
  await expect(tool('Rectangle')).toBeChecked()
  await page.keyboard.press('Escape')
  await expect(tool('Pin')).toBeChecked()
  expect((await readMap(map.id)).areas).toHaveLength(2)

  // The player sees the polygon and nothing of the circle.
  const wrenPage = await wren.context.newPage()
  const wrenCsp = await watchCsp(wrenPage)
  const bodies = collectBodies(wrenPage)
  await wrenPage.goto(`/maps/${map.id}`)
  const canvas = wrenPage.getByRole('region', { name: `Map: ${mapTitle}` })
  const chip = canvas.getByRole('button', { name: `${regionTitle}, area` })
  await expect(chip).toBeVisible()
  await expect(canvas.locator('path.lf-area')).toHaveCount(1)
  await expect(wrenPage.getByText(circleTitle)).toHaveCount(0)
  await expectAccessible(wrenPage)

  // A click inside the fill, away from the label chip, opens the region: on the path itself, so
  // the click fails should the chip lie over that point.
  const wrenImage = await canvas.locator('img.leaflet-image-layer').boundingBox()
  const fill = canvas.locator('path.lf-area')
  const fillBox = await fill.boundingBox()
  if (!wrenImage || !fillBox) throw new Error('the map image or the area has no box')
  await fill.click({
    position: {
      x: wrenImage.x + wrenImage.width * 0.34 - fillBox.x,
      y: wrenImage.y + wrenImage.height * 0.64 - fillBox.y,
    },
  })
  await expect(wrenPage).toHaveURL(new RegExp(`/p/${region.id}`))
  await expect(wrenPage.getByRole('heading', { level: 1, name: regionTitle })).toBeVisible()

  // So does Enter on the label chip.
  await wrenPage.goBack()
  await expect(chip).toBeVisible()
  await chip.focus()
  await wrenPage.keyboard.press('Enter')
  await expect(wrenPage).toHaveURL(new RegExp(`/p/${region.id}`))
  // The region lists the area under "On maps", and "Show on map" in its header opens the map with
  // that area highlighted alone (ADR-138). The region lists no maps: the area is its place.
  const onMaps = wrenPage.getByRole('region', { name: 'On maps' })
  await expect(onMaps.getByRole('link', { name: 'Show on map' })).toHaveAttribute(
    'href',
    `/maps/${map.id}?area=${polygon?.id ?? ''}`,
  )
  await wrenPage.getByRole('article').locator('header').getByRole('link', { name: 'Show on map' }).click()
  await expect(wrenPage).toHaveURL(new RegExp(`/maps/${map.id}\\?area=${polygon?.id ?? ''}$`))
  await expect(canvas.locator('path.lf-area--highlighted')).toHaveCount(1)
  await expect(canvas.locator('.lf-area-label--highlighted')).toHaveCount(1)
  // The circle's id in `?area=` shows nothing, like any unknown id (INV-4).
  await wrenPage.goto(`/maps/${map.id}?area=${circle?.id ?? ''}`)
  await expect(chip).toBeVisible()
  await expect(canvas.locator('.lf-area--highlighted, .lf-area-label--highlighted')).toHaveCount(0)

  const texts = await Promise.all(bodies)
  // The bodies were read: the polygon Wren sees is in them.
  expect(texts.some((text) => text.includes(polygon?.id ?? 'no polygon id'))).toBe(true)
  for (const text of texts) {
    for (const hidden of [circleTitle, circle?.id ?? 'no circle id']) expect(text).not.toContain(hidden)
  }
  expect(await wrenCsp(), 'Content-Security-Policy violations').toEqual([])
  await wren.context.close()
})

// Moving a group keeps focus with it, from the keyboard, in a real browser: React moves the row's
// node, and at either end the pressed button turns aria-disabled, so focus goes to the other one.
test('the DM reorders groups from the keyboard, and focus stays with the moved group', async ({
  page,
}, testInfo) => {
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const api = page.request
  const post = async (url: string, data: unknown) => {
    const response = await api.post(url, { data, headers: { Origin: origin } })
    expect(response.ok(), await response.text()).toBe(true)
    return (await response.json()) as { id: string }
  }
  const universe = await post('/api/v1/universes', { name: `Legend ${run}` })
  const map = await post('/api/v1/maps', { universeId: universe.id, title: `Legend map ${run}` })
  for (const name of ['Towns', 'Ruins', 'Camps']) await post(`/api/v1/maps/${map.id}/groups`, { name })
  const names = async () =>
    ((await (await api.get(`/api/v1/maps/${map.id}`)).json()) as { groups?: { name: string }[] }).groups?.map(
      (group) => group.name,
    )

  await page.goto(`/maps/${map.id}/edit`)
  await page.getByRole('tab', { name: 'Groups' }).click()
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  await button('Move Towns down').focus()
  await page.keyboard.press('Enter')
  await expect.poll(names).toEqual(['Ruins', 'Towns', 'Camps'])
  await expect(button('Move Towns down')).toBeFocused()
  // To the bottom: Down turns aria-disabled, and focus moves to Up.
  await page.keyboard.press('Enter')
  await expect.poll(names).toEqual(['Ruins', 'Camps', 'Towns'])
  await expect(button('Move Towns down')).toHaveAttribute('aria-disabled', 'true')
  await expect(button('Move Towns up')).toBeFocused()
  // And back to the top, where focus moves to Down.
  await page.keyboard.press('Enter')
  await page.keyboard.press('Enter')
  await expect.poll(names).toEqual(['Towns', 'Ruins', 'Camps'])
  await expect(button('Move Towns up')).toHaveAttribute('aria-disabled', 'true')
  await expect(button('Move Towns down')).toBeFocused()
  await expectAccessible(page)
})

// ADR-136 and ADR-138 from the DM's side: a region's maps are added and reordered from the
// keyboard (a select plus "Add map", which never adds on its own, and the move buttons, which keep
// focus), and the page shows them in that order, the first being the one its header opens.
test('the DM lists a region’s maps from the keyboard, in the order the page shows', async ({
  page,
}, testInfo) => {
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const api = page.request
  const post = async (url: string, data: unknown) => {
    const response = await api.post(url, { data, headers: { Origin: origin } })
    expect(response.ok(), await response.text()).toBe(true)
    return (await response.json()) as { id: string }
  }
  const universe = await post('/api/v1/universes', { name: `Atlas ${run}` })
  const region = await post('/api/v1/pages', {
    universeId: universe.id,
    kind: 'region',
    title: `Ashvale ${run}`,
  })
  // The universe's maps come sorted by title: Coast, Hills, Mines.
  const coast = await post('/api/v1/maps', { universeId: universe.id, title: `Coast ${run}` })
  const hills = await post('/api/v1/maps', { universeId: universe.id, title: `Hills ${run}` })
  const mines = await post('/api/v1/maps', { universeId: universe.id, title: `Mines ${run}` })
  const listed = async () =>
    (
      (await (await api.get(`/api/v1/pages/${region.id}`)).json()) as {
        sheet?: { quickFacts?: { mainMap?: { value?: string[] } } }
      }
    ).sheet?.quickFacts?.mainMap?.value

  await page.goto(`/edit/${region.id}`)
  const select = page.getByRole('combobox', { name: 'Maps Map to add' })
  const add = page.getByRole('button', { name: 'Add map', exact: true })
  const rows = page.getByRole('list', { name: 'Maps', exact: true }).getByRole('listitem')
  await expect(select).toHaveValue(coast.id)

  // The first map offered, added with Enter on the button.
  await select.focus()
  await page.keyboard.press('Tab')
  await expect(add).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(rows).toHaveCount(1)
  await expect(rows.first()).not.toContainText('Main map')
  // Choosing another map in the select only picks it; the button adds it.
  await page.keyboard.press('Shift+Tab')
  await expect(select).toBeFocused()
  await expect(select).toHaveValue(hills.id)
  await page.keyboard.press('ArrowDown')
  await expect(select).toHaveValue(mines.id)
  await expect(rows).toHaveCount(1)
  await page.keyboard.press('Tab')
  await page.keyboard.press('Enter')
  await expect(rows).toHaveCount(2)
  await expect(rows.first()).toContainText('Main map')
  // The last one: the select has nothing left to offer, the button stays focused and says so.
  await page.keyboard.press('Shift+Tab')
  await page.keyboard.press('Tab')
  await expect(add).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(rows).toHaveCount(3)
  await expect(select).toBeDisabled()
  await expect(add).toBeFocused()
  await expect(add).toHaveAttribute('aria-disabled', 'true')
  await expect(add).toHaveAccessibleDescription('Every map of this universe is listed.')
  await expect.poll(listed).toEqual([coast.id, mines.id, hills.id])

  // Hills moved to the top, from the keyboard: focus stays on the moved row's button, and moves
  // to its other button at the top, where "up" turns aria-disabled.
  const up = page.getByRole('button', { name: `Move Hills ${run} up`, exact: true })
  await up.focus()
  await page.keyboard.press('Enter')
  await expect(up).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(up).toHaveAttribute('aria-disabled', 'true')
  await expect(page.getByRole('button', { name: `Move Hills ${run} down`, exact: true })).toBeFocused()
  await expect(rows.first()).toContainText(`Hills ${run}`)
  await expect(rows.first()).toContainText('Main map')
  await expect.poll(listed).toEqual([hills.id, coast.id, mines.id])
  await expect(page.getByRole('status').filter({ hasText: /^Saved$/ })).toBeVisible({ timeout: 10_000 })
  await expectAccessible(page)

  // The page lists the maps in the DM's order, not by title, and its header opens the main map.
  // Nothing links the region on a map yet, so the DM is told where to mark it.
  await page.getByRole('button', { name: 'Done', exact: true }).click()
  await expect(page).toHaveURL(new RegExp(`/p/${region.id}`))
  const facts = page.getByRole('complementary', { name: 'Region facts' })
  await expect(facts.getByRole('listitem')).toHaveText([`Hills ${run}`, `Coast ${run}`, `Mines ${run}`])
  await expect(
    page
      .getByRole('article')
      .locator('header')
      .getByRole('link', { name: `Open Hills ${run}` }),
  ).toHaveAttribute('href', `/maps/${hills.id}`)
  await expect(page.getByText('Not marked on a map yet.')).toBeVisible()
  await expect(page.getByRole('link', { name: `Mark it on Hills ${run}` })).toHaveAttribute(
    'href',
    `/maps/${hills.id}/edit`,
  )
  await expectAccessible(page)
})
