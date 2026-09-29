import type { Page } from '@playwright/test'

import { expect, expectAccessible, test, watchCsp } from './fixtures'
import { invitePlayer } from './players'

/** Creates a page of a kind from the "New page" dialog; the editor opens. Returns its id. */
async function createPage(page: Page, button: string, kind: string, title: string): Promise<string> {
  await page.getByRole('main').getByRole('button', { name: button }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('radio', { name: kind, exact: true }).check()
  await dialog.getByLabel('Title').fill(title)
  await dialog.getByRole('button', { name: 'Create page' }).click()
  await expect(page).toHaveURL(/\/edit\//)
  return page.url().split('/edit/')[1]?.split(/[/?#]/)[0] ?? ''
}

/** Shows the page being edited to all players, waits for the autosave and leaves the editor. */
async function publishAndLeave(page: Page) {
  await page.getByRole('group', { name: 'Who can see this page' }).getByLabel('All players').check()
  await expect(page.getByRole('status').filter({ hasText: /^Saved$/ })).toBeVisible({ timeout: 10_000 })
  await page.getByRole('button', { name: 'Done', exact: true }).click()
  await expect(page).not.toHaveURL(/\/edit\//)
}

/** Adds a relation from the page being viewed, with an audience. */
async function addRelation(page: Page, kind: string, other: string, players: 'all' | string[]) {
  await page
    .getByRole('region', { name: 'Relationships' })
    .getByRole('button', { name: 'Add relationship' })
    .click()
  const dialog = page.getByRole('dialog', { name: 'Add a relationship' })
  await dialog.getByRole('combobox', { name: 'Relationship', exact: true }).selectOption({ label: kind })
  await dialog.getByLabel('Other page').fill(other.split(' ')[0] ?? other)
  await dialog.getByRole('button', { name: new RegExp(`^${other}`) }).click()
  const audience = dialog.getByRole('group', { name: 'Who can see this relationship' })
  if (players === 'all') {
    await audience.getByLabel('All players').check()
  } else {
    await audience.getByLabel('Specific players').check()
    for (const name of players) await audience.getByLabel(name).check()
  }
  await dialog.getByRole('button', { name: 'Add relationship' }).click()
  await expect(dialog).toBeHidden()
}

// SPEC §12 M4 done-criterion: a Region → Site → Character chain (born there, living there) with
// mixed audiences shows correct inverses and derived lists for the DM and for players A and B.
test('a region, site and character show each viewer their own relations', async ({
  page,
  browser,
}, testInfo) => {
  test.setTimeout(150_000)
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const api = page.request
  const region = `Sword Coast ${run}`
  const site = `Yawning Portal ${run}`
  const character = `Durnan ${run}`

  const mira = await invitePlayer(api, browser, testInfo, origin, `mira-m4-${run}`, `Mira ${run}`)
  const tobin = await invitePlayer(api, browser, testInfo, origin, `tobin-m4-${run}`, `Tobin ${run}`)
  const universe = (await (
    await api.post('/api/v1/universes', {
      data: { name: `Faerûn ${run}`, audience: { kind: 'allPlayers' } },
      headers: { Origin: origin },
    })
  ).json()) as { id: string }

  // The DM builds the chain: a region, a site located in it, and a character.
  await page.goto(`/u/${universe.id}`)
  const regionId = await createPage(page, 'New page', 'Region', region)
  await publishAndLeave(page)
  const siteId = await createPage(page, 'New page under this one', 'Site', site)
  await expect(page.getByLabel('Located in')).toHaveValue(regionId)
  await publishAndLeave(page)
  await page.goto(`/u/${universe.id}`)
  const characterId = await createPage(page, 'New page', 'Character', character)
  await page
    .getByRole('combobox', { name: 'Type', exact: true })
    .selectOption({ label: 'Non-player character' })
  await page.getByRole('combobox', { name: 'Status', exact: true }).selectOption({ label: 'Alive' })
  // The status is Mira's to know.
  await page.getByRole('button', { name: /^Who can see Status/ }).click()
  await page.getByLabel('Choose who can see it').check()
  const statusAudience = page.getByRole('group', { name: 'Who can see it' })
  await statusAudience.getByLabel('Specific players').check()
  await statusAudience.getByLabel(mira.name).check()
  await page.keyboard.press('Escape')
  await expectAccessible(page)
  await publishAndLeave(page)

  // Born there (everyone may know), living there (only Mira).
  await addRelation(page, 'born in', site, 'all')
  await addRelation(page, 'resides in', site, [mira.name])
  const relations = page.getByRole('region', { name: 'Relationships' })
  await expect(relations.getByText('born in')).toBeVisible()
  await expect(relations.getByText('resides in')).toBeVisible()
  await expectAccessible(page)
  const dmView = (await (await api.get(`/api/v1/pages/${characterId}`)).json()) as {
    relations: { id: string; kind: string }[]
  }
  const residesId = dmView.relations.find((relation) => relation.kind === 'residesIn')?.id
  expect(residesId).toBeTruthy()

  // The DM sees the inverses on the site, and the derived lists on the site and the region.
  await page.goto(`/p/${siteId}`)
  await expect(relations.getByText('birthplace of')).toBeVisible()
  await expect(relations.getByText('residence of')).toBeVisible()
  const here = page.getByRole('region', { name: 'Characters here' })
  await expect(here.getByRole('link', { name: character })).toBeVisible()
  await expect(here.getByText('lives here')).toBeVisible()
  await page.goto(`/p/${regionId}`)
  const notable = page.getByRole('region', { name: 'Notable characters' })
  await expect(notable.getByRole('link', { name: character })).toBeVisible()
  await expect(notable.getByText('born here, lives here')).toBeVisible()
  await expect(notable.getByRole('link', { name: site })).toBeVisible()
  await expectAccessible(page)

  // Mira sees both relations, both inverses, the status and both derived entries.
  const miraPage = await mira.context.newPage()
  const miraCsp = await watchCsp(miraPage)
  await miraPage.goto(`/p/${characterId}`)
  const miraRelations = miraPage.getByRole('region', { name: 'Relationships' })
  await expect(miraRelations.getByText('born in')).toBeVisible()
  await expect(miraRelations.getByText('resides in')).toBeVisible()
  await expect(
    miraPage.getByRole('complementary', { name: 'Character facts' }).getByText('Alive'),
  ).toBeVisible()
  await expectAccessible(miraPage)
  await miraPage.goto(`/p/${siteId}`)
  await expect(miraRelations.getByText('birthplace of')).toBeVisible()
  await expect(miraRelations.getByText('residence of')).toBeVisible()
  await expect(
    miraPage.getByRole('region', { name: 'Characters here' }).getByText('lives here'),
  ).toBeVisible()
  await miraPage.goto(`/p/${regionId}`)
  await expect(
    miraPage.getByRole('region', { name: 'Notable characters' }).getByText('born here, lives here'),
  ).toBeVisible()

  // Tobin sees only the birth: no residence, no status, no "characters here" on the site.
  const tobinPage = await tobin.context.newPage()
  const tobinCsp = await watchCsp(tobinPage)
  const bodies: Promise<string>[] = []
  tobinPage.on('response', (response) => {
    if (response.url().includes('/api/')) bodies.push(response.text().catch(() => ''))
  })
  await tobinPage.goto(`/p/${characterId}`)
  const tobinRelations = tobinPage.getByRole('region', { name: 'Relationships' })
  await expect(tobinRelations.getByText('born in')).toBeVisible()
  await expect(tobinRelations.getByText('resides in')).toHaveCount(0)
  await expect(tobinPage.getByText('Alive')).toHaveCount(0)
  await expect(tobinPage.getByText('Status', { exact: true })).toHaveCount(0)
  await expectAccessible(tobinPage)
  await tobinPage.goto(`/p/${siteId}`)
  await expect(tobinRelations.getByText('birthplace of')).toBeVisible()
  await expect(tobinRelations.getByText('residence of')).toHaveCount(0)
  await expect(tobinPage.getByRole('region', { name: 'Characters here' })).toHaveCount(0)
  await tobinPage.goto(`/p/${regionId}`)
  const tobinNotable = tobinPage.getByRole('region', { name: 'Notable characters' })
  await expect(tobinNotable.getByRole('link', { name: character })).toBeVisible()
  await expect(tobinNotable.getByText(/^born here ·/)).toBeVisible()
  await expect(tobinNotable).not.toContainText('lives here')

  const everything = (await Promise.all(bodies)).join('\n')
  expect(everything).not.toContain(String(residesId))
  expect(everything).not.toContain('residesIn')
  expect(everything).not.toContain('"alive"')

  expect(await miraCsp(), 'Content-Security-Policy violations (Mira)').toEqual([])
  expect(await tobinCsp(), 'Content-Security-Policy violations (Tobin)').toEqual([])
  await mira.context.close()
  await tobin.context.close()
})
