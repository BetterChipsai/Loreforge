import { expect, expectAccessible, test, watchCsp } from './fixtures'
import { invitePlayer } from './players'

// SPEC §12 M7 done-criterion: revealing a secret block to player A puts that page into A's feed
// and makes its text findable by A, and changes nothing for B.
test("a reveal reaches the player's feed and search, and changes nothing for the other", async ({
  page,
  browser,
}, testInfo) => {
  test.setTimeout(180_000)
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const api = page.request
  const word = `lanternkey${run}`.toLowerCase()
  const title = `The lighthouse ${run}`

  const mira = await invitePlayer(api, browser, testInfo, origin, `mira-m7-${run}`, `Mira ${run}`)
  const tobin = await invitePlayer(api, browser, testInfo, origin, `tobin-m7-${run}`, `Tobin ${run}`)
  const miraId = ((await (await mira.context.request.get('/api/v1/auth/me')).json()) as { id: string }).id
  const universe = (await (
    await api.post('/api/v1/universes', {
      data: { name: `Coast ${run}`, audience: { kind: 'allPlayers' } },
      headers: { Origin: origin },
    })
  ).json()) as { id: string }
  const secret = (audience: unknown) => ({
    type: 'secretBlock',
    attrs: { id: '0191f0e0-0000-7000-8000-00000000c0de', audience, label: null },
    content: [{ type: 'paragraph', content: [{ type: 'text', text: `The keeper hides the ${word}.` }] }],
  })
  const body = (audience: unknown) => ({
    type: 'doc',
    content: [
      { type: 'paragraph', content: [{ type: 'text', text: 'Its lamp burns all night.' }] },
      secret(audience),
    ],
  })
  const created = await api.post('/api/v1/pages', {
    data: { universeId: universe.id, title, audience: { kind: 'allPlayers' }, body: body({ kind: 'dm' }) },
    headers: { Origin: origin },
  })
  expect(created.ok(), await created.text()).toBe(true)
  const pageId = ((await created.json()) as { id: string }).id

  // Both players start caught up; the page is in their views, without the block.
  const tobinApi = tobin.context.request
  await expect
    .poll(
      async () =>
        ((await (await tobinApi.get(`/api/v1/pages/${pageId}`)).json()) as { updatedAt?: string }).updatedAt,
    )
    .toBeTruthy()
  for (const player of [mira, tobin]) {
    const read = await player.context.request.post('/api/v1/home/read', { headers: { Origin: origin } })
    expect(read.status()).toBe(204)
  }
  const tobinViews = async () =>
    Promise.all(
      [
        `/api/v1/home`,
        `/api/v1/pages/${pageId}`,
        `/api/v1/search?q=${word}&mode=full`,
        `/api/v1/search?q=keeper&mode=full`,
      ].map(async (uri) => (await tobinApi.get(uri)).text()),
    )
  const before = await tobinViews()

  // The DM reveals the block to Mira.
  const current = (await (await api.get(`/api/v1/pages/${pageId}`)).json()) as { dm: { version: number } }
  const revealed = await api.patch(`/api/v1/pages/${pageId}`, {
    data: { version: current.dm.version, body: body({ kind: 'players', players: [miraId] }) },
    headers: { Origin: origin },
  })
  expect(revealed.ok(), await revealed.text()).toBe(true)

  // Mira's home lists the page under "New for you", and search finds the revealed text.
  const miraPage = await mira.context.newPage()
  const miraCsp = await watchCsp(miraPage)
  await expect
    .poll(
      async () => {
        await miraPage.goto('/')
        const feed = miraPage.getByRole('region', { name: 'New for you' })
        return feed.getByRole('link', { name: title }).count()
      },
      { timeout: 30_000 },
    )
    .toBe(1)
  await expectAccessible(miraPage)
  // The shortcut the app chose for the platform the browser reports (not the host's), as the
  // header's button announces it: "Control+K", or "Meta+K" on Apple devices.
  const shortcut = await miraPage.getByRole('button', { name: 'Search…' }).getAttribute('aria-keyshortcuts')
  expect(shortcut).toMatch(/^(Control|Meta)\+K$/)
  await miraPage.keyboard.press((shortcut ?? '').replace(/K$/, 'k'))
  const palette = miraPage.getByRole('dialog', { name: 'Search' })
  await palette.getByLabel('Search pages', { exact: true }).fill(word)
  const hit = palette.getByRole('option', { name: new RegExp(title) })
  await expect(hit).toBeVisible({ timeout: 15_000 })
  await expect(hit.locator('mark')).toContainText(word)
  await expectAccessible(miraPage)
  await miraPage.keyboard.press('Enter')
  await expect(miraPage).toHaveURL(new RegExp(`/p/${pageId}`))
  await expect(miraPage.getByText(`The keeper hides the ${word}.`)).toBeVisible()

  // Tobin's feed, page and search answers are byte-for-byte what they were.
  const after = await tobinViews()
  expect(after).toEqual(before)
  expect(after.join('')).not.toContain(word)
  expect(await miraCsp(), 'Content-Security-Policy violations').toEqual([])
  await mira.context.close()
  await tobin.context.close()
})
