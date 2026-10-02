import { crc32, deflateSync } from 'node:zlib'

import type { APIRequestContext } from '@playwright/test'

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
test('players see only their pins, and tiles of hidden maps and layers are missing', async ({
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

  // The DM creates the map from the universe's maps list.
  await page.goto(`/u/${universe.id}`)
  await page.goto('/maps')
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

  // Mira sees the map with the open pins only.
  const miraPage = await mira.context.newPage()
  const miraCsp = await watchCsp(miraPage)
  const bodies: Promise<string>[] = []
  miraPage.on('response', (response) => {
    if (response.url().includes('/api/') && !response.url().includes('/map-images/')) {
      bodies.push(response.text().catch(() => ''))
    }
  })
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

  // Nothing Mira's browser received names what she can't see.
  for (const text of await Promise.all(bodies)) {
    for (const hidden of [
      `Smugglers cove ${run}`,
      `Hidden vault ${run}`,
      vault.id,
      `Under the Vale ${run}`,
      overlay,
    ]) {
      expect(text).not.toContain(hidden)
    }
  }
  expect(await miraCsp(), 'Content-Security-Policy violations').toEqual([])
  await mira.context.close()
})
