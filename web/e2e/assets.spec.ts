import { crc32, deflateSync } from 'node:zlib'

import { expect, expectAccessible, test, watchCsp } from './fixtures'
import { invitePlayer } from './players'

/** A PNG of `width` × `height` pixels whose colors depend on `seed`. */
function png(width: number, height: number, seed: number): Buffer {
  const row = width * 3 + 1
  const raw = Buffer.alloc(row * height)
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const at = y * row + 1 + x * 3
      raw[at] = (seed * 37 + x * 5) & 255
      raw[at + 1] = (y * 9) & 255
      raw[at + 2] = (x * y + seed * 11) & 255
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

// SPEC §12 M5 done-criterion: a player gets a 404 for an image that only appears inside a secret
// block they can't see, yet can load the portrait of a page they can see.
test('an image in a hidden secret block is a 404 while a visible portrait loads', async ({
  page,
  browser,
}, testInfo) => {
  test.setTimeout(120_000)
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const api = page.request
  const title = `Harbor master ${run}`
  const portraitAlt = `The harbor master ${run}`
  const ledgerAlt = `The smugglers' ledger ${run}`

  const mira = await invitePlayer(api, browser, testInfo, origin, `mira-m5-${run}`, `Mira ${run}`)
  const universe = (await (
    await api.post('/api/v1/universes', {
      data: { name: `Emberly ${run}`, audience: { kind: 'allPlayers' } },
      headers: { Origin: origin },
    })
  ).json()) as { id: string }

  // The DM creates a character.
  await page.goto(`/u/${universe.id}`)
  await page.getByRole('main').getByRole('button', { name: 'New page' }).click()
  const create = page.getByRole('dialog')
  await create.getByRole('radio', { name: 'Character', exact: true }).check()
  await create.getByLabel('Title').fill(title)
  await create.getByRole('button', { name: 'Create page' }).click()
  await expect(page).toHaveURL(/\/edit\//)
  const pageId = page.url().split('/edit/')[1]?.split(/[/?#]/)[0] ?? ''

  // Its portrait, uploaded from the image picker and described.
  const portrait = page.getByRole('group', { name: 'Portrait', exact: true })
  await portrait.getByRole('button', { name: 'Choose image' }).click()
  const picker = page.getByRole('dialog', { name: 'Choose an image' })
  await picker
    .getByLabel('Image file to upload', { exact: true })
    .setInputFiles({ name: 'harbor-master.png', mimeType: 'image/png', buffer: png(48, 64, 1) })
  await expect(picker).toBeHidden()
  await portrait.getByLabel('Describe the image', { exact: true }).fill(portraitAlt)

  // A ledger in a secret block, which starts DM-only (INV-6).
  await page.getByRole('textbox', { name: 'Text', exact: true }).click()
  await page.keyboard.type('He keeps the books.')
  await page.keyboard.press('Enter')
  await page.keyboard.type('/secret')
  await page.keyboard.press('Enter')
  const chooser = page.waitForEvent('filechooser')
  await page.keyboard.type('/image')
  await page.keyboard.press('Enter')
  await (await chooser).setFiles({ name: 'ledger.png', mimeType: 'image/png', buffer: png(64, 40, 2) })
  const alt = page.getByLabel('Alt text', { exact: true })
  await expect(alt).toBeFocused({ timeout: 10_000 })
  await alt.fill(ledgerAlt)
  await expectAccessible(page)

  await page.getByRole('group', { name: 'Who can see this page' }).getByLabel('All players').check()
  await expect(page.getByRole('status').filter({ hasText: /^Saved$/ })).toBeVisible({ timeout: 10_000 })
  await page.getByRole('button', { name: 'Done', exact: true }).click()
  await expect(page).not.toHaveURL(/\/edit\//)

  // The DM sees both: the portrait, and the ledger inside the sealed block.
  await expect(page.getByRole('img', { name: portraitAlt })).toBeVisible()
  await expect(page.getByRole('img', { name: ledgerAlt })).toBeVisible()
  await expectAccessible(page)
  const view = (await (await api.get(`/api/v1/pages/${pageId}`)).json()) as {
    image?: { assetId: string }
    body?: unknown
  }
  const portraitId = view.image?.assetId ?? ''
  const ledgerId = /"assetId":"([0-9a-f-]{36})"/.exec(JSON.stringify(view.body))?.[1] ?? ''
  expect(portraitId).not.toBe('')
  expect(ledgerId).not.toBe('')

  // Mira sees the page and its portrait, and the portrait's file loads.
  const miraPage = await mira.context.newPage()
  const miraCsp = await watchCsp(miraPage)
  const bodies: Promise<string>[] = []
  miraPage.on('response', (response) => {
    if (response.url().includes('/api/')) bodies.push(response.text().catch(() => ''))
  })
  await miraPage.goto(`/p/${pageId}`)
  await expect(miraPage.getByText('He keeps the books.')).toBeVisible()
  const shown = miraPage.getByRole('img', { name: portraitAlt })
  await expect(shown).toBeVisible()
  await expect
    .poll(() => shown.evaluate((image: HTMLImageElement) => image.complete && image.naturalWidth > 0))
    .toBe(true)
  expect((await mira.context.request.get(`/api/v1/assets/${portraitId}/display`)).status()).toBe(200)

  // The ledger isn't there, its file is a 404 like a missing one, and nothing names it.
  await expect(miraPage.getByRole('img', { name: ledgerAlt })).toHaveCount(0)
  for (const variant of ['display', 'thumb']) {
    expect((await mira.context.request.get(`/api/v1/assets/${ledgerId}/${variant}`)).status()).toBe(404)
  }
  const missing = await mira.context.request.get(`/api/v1/assets/${crypto.randomUUID()}/display`)
  const hidden = await mira.context.request.get(`/api/v1/assets/${ledgerId}/display`)
  expect(await hidden.text()).toBe(await missing.text())
  for (const text of await Promise.all(bodies)) {
    expect(text).not.toContain(ledgerId)
    expect(text).not.toContain('ledger')
  }
  await expectAccessible(miraPage)
  expect(await miraCsp(), 'Content-Security-Policy violations').toEqual([])
  await mira.context.close()
})
