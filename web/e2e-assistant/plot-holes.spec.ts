import { expect, expectAccessible, test } from '../e2e/fixtures'
import { invitePlayer } from '../e2e/players'
import { expectNoHorizontalScroll, forgetModelRequests, modelRequests, openAssistantFromNav } from './helpers'

// ADR-162: the Plothole finder. A DM starts a check from its own button on the Assistant page; the
// server reads each page with the pages connected to it and asks the fake Ollama, which reports a
// contradiction on every page whose text says it "clashes" (e2e-assistant/fake-ollama.mjs).

const runOf = (project: string) => `${project}${Date.now().toString(36)}`

function text(words: string) {
  return { type: 'doc', content: [{ type: 'paragraph', content: [{ type: 'text', text: words }] }] }
}

test('a DM checks a universe for plot holes, follows the link and dismisses one; players get no button', async ({
  page,
  browser,
  isMobile,
}, testInfo) => {
  test.setTimeout(120_000)
  const run = runOf(testInfo.project.name)
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const headers = { Origin: origin }
  const universeName = `Holes ${run}`
  const universe = (await (
    await page.request.post('/api/v1/universes', {
      data: { name: universeName, audience: { kind: 'allPlayers' } },
      headers,
    })
  ).json()) as { id: string }
  // A second universe, so the finder asks which one to check.
  const other = await page.request.post('/api/v1/universes', {
    data: { name: `Elsewhere ${run}`, audience: { kind: 'dm' } },
    headers,
  })
  expect(other.ok(), await other.text()).toBe(true)
  const make = async (title: string, words: string) => {
    const created = await page.request.post('/api/v1/pages', {
      data: { universeId: universe.id, title, audience: { kind: 'dm' }, body: text(words) },
      headers,
    })
    expect(created.ok(), await created.text()).toBe(true)
    return ((await created.json()) as { id: string }).id
  }
  const mira = `Mira ${run}`
  const miraId = await make(mira, `Mira is 30. The temple notes say she is 52, which clashes.`)
  await make(`Temple ${run}`, `The temple of the tide, where Mira served as a girl.`)
  await forgetModelRequests(page.request)

  await openAssistantFromNav(page, isMobile)
  await page.getByRole('button', { name: 'Plothole finder' }).click()
  const panel = page.getByRole('region', { name: 'Plothole finder' })
  await expect(panel.getByRole('heading', { name: 'Plothole finder' })).toBeVisible()
  await panel.getByRole('combobox', { name: 'Universe' }).selectOption({ label: universeName })
  await panel.getByRole('radio', { name: /^Every page/ }).check()
  await expectAccessible(page)
  await panel.getByRole('button', { name: 'Find plot holes' }).click()

  await expect(panel.getByText('Done: 1 possible plot hole.')).toBeVisible({ timeout: 30_000 })
  const card = panel.getByRole('article', { name: `Two ages for ${mira}` })
  await expect(card).toBeVisible()
  await expect(card.getByText('Contradiction')).toBeVisible()
  await expect(card.getByText(/gives two different ages/)).toBeVisible()
  await expectAccessible(page)
  await expectNoHorizontalScroll(page)

  // The model read both pages, as the DM sees them, and only through the report tool.
  const sent = await modelRequests(page.request)
  expect(sent).toHaveLength(2)
  for (const request of sent) {
    expect(request.tools?.map((tool) => tool.function?.name)).toEqual(['report_plot_holes'])
  }
  expect(JSON.stringify(sent)).toContain('clashes')

  // Dismissed, it leaves the list; it can come back.
  await card.getByRole('button', { name: 'Dismiss' }).click()
  await expect(panel.getByText('You dismissed every plot hole of this check.')).toBeVisible()
  await panel.getByRole('button', { name: 'Show 1 dismissed' }).click()
  await card.getByRole('button', { name: 'Bring back' }).click()
  await expect(panel.getByText('You dismissed every plot hole of this check.')).toHaveCount(0)

  // The check stays after a reload; the page it names opens from the card.
  await page.reload()
  await expect(card).toBeVisible()
  await card.getByRole('link', { name: mira }).first().click()
  await expect(page).toHaveURL(new RegExp(miraId))

  // A player has no Plothole finder, and its API answers them 403 like every DM-only route.
  const player = await invitePlayer(page.request, browser, testInfo, origin, `holes-${run}`, `Holes ${run}`)
  const playerPage = await player.context.newPage()
  await openAssistantFromNav(playerPage, isMobile)
  await expect(playerPage.getByRole('button', { name: 'New chat' }).first()).toBeVisible()
  await expect(playerPage.getByRole('button', { name: 'Plothole finder' })).toHaveCount(0)
  expect((await player.context.request.get('/api/v1/plot-holes')).status()).toBe(403)
})
