import { readFileSync } from 'node:fs'

import { expect, expectAccessible, test } from '../e2e/fixtures'
import { ask, expectLoaded, openSourcebooks } from './helpers'

declare global {
  interface Window {
    __sawProgress?: boolean
  }
}

const ENTITY = 'example-bestiary-a34e3167-creature-ash-wyrmling-p12'

test('the DM opens Sourcebooks from the sidebar and sees the library’s status', async ({
  page,
  isMobile,
}) => {
  await openSourcebooks(page, isMobile)
  const status = page.getByRole('region', { name: 'Library status' })
  await expect(status).toContainText('5 entries · 2 books · 24 passages')
  await expect(status).toContainText('Model: qwen2.5:14b-instruct-q4_K_M')
  await expect(page.getByRole('tab', { name: 'Ask' })).toHaveAttribute('aria-selected', 'true')
  await expectAccessible(page)
})

test('a lookup shows the statblock, its source as printed and a Foundry download', async ({
  page,
  isMobile,
}) => {
  await openSourcebooks(page, isMobile)
  await page.getByRole('tab', { name: 'Look up' }).click()
  const box = page.getByRole('searchbox', { name: 'Name or question' })

  // An ambiguous name offers candidates; picking one looks it up.
  await box.fill('ash')
  await page.getByRole('button', { name: 'Look up', exact: true }).click()
  const candidates = page.getByRole('list', { name: 'Did you mean one of these?' })
  await candidates.getByRole('button', { name: /Ash Wyrmling/ }).click()
  await expect(box).toHaveValue('Ash Wyrmling')

  const card = page.getByRole('article', { name: 'Ash Wyrmling' })
  await expect(card.locator('pre')).toContainText('Armor Class 14 (natural armor)')
  await expect(card.getByText('[Example Bestiary.pdf p.12]')).toBeVisible()
  await card.getByRole('button', { name: 'Show source' }).click()
  await expectLoaded(card.getByRole('img', { name: 'Ash Wyrmling as printed in Example Bestiary.pdf' }))
  await expectAccessible(page)

  const [download] = await Promise.all([
    page.waitForEvent('download'),
    card.getByRole('link', { name: 'Download for Foundry' }).click(),
  ])
  expect(download.suggestedFilename()).toBe(`${ENTITY}.foundry.json`)
  const document = JSON.parse(readFileSync(await download.path(), 'utf8')) as { name: string; type: string }
  expect(document).toMatchObject({ name: 'Ash Wyrmling', type: 'npc' })

  // Nothing found says so, and the nearest entries are not offered as matches.
  await box.fill('grskvel doombeast')
  await box.press('Enter')
  await expect(page.getByText('Not in your library', { exact: true })).toBeVisible()
  await expect(
    page.getByRole('list', { name: 'The nearest entries. None of them is a match.' }),
  ).toBeVisible()
})

test('an answer cites its pages, and a citation opens the page', async ({ page, isMobile }) => {
  await openSourcebooks(page, isMobile)
  await ask(page, 'How does Cinder Breath work?')
  const log = page.getByRole('log', { name: 'Conversation' })
  await expect(log.getByText(/Cinder Breath recharges on a 5 or 6/)).toBeVisible()
  const chips = log.getByRole('button', { name: /^Example Bestiary p\./ })
  await expect(chips).toHaveCount(3)
  await expectAccessible(page)

  await chips.first().click()
  const dialog = page.getByRole('dialog', { name: 'Example Bestiary.pdf' })
  await expectLoaded(dialog.getByRole('img', { name: 'Page 12 of Example Bestiary.pdf' }))
  await expectAccessible(page)
  await dialog.getByRole('button', { name: 'Close' }).click()
  await expect(dialog).toBeHidden()
})

test('markup in an answer stays text', async ({ page, isMobile }) => {
  const alerts: string[] = []
  page.on('dialog', (dialog) => {
    alerts.push(dialog.message())
    void dialog.dismiss()
  })
  await openSourcebooks(page, isMobile)
  await ask(page, 'inject something')
  const log = page.getByRole('log', { name: 'Conversation' })
  await expect(log.getByText(/Careful: <img src=x onerror=alert\(1\)> is not a spell/)).toBeVisible()
  // The marker-looking text is a chip with the literal label; no image element exists.
  await expect(log.getByText('<img src=x onerror=alert(1)> p.3')).toBeVisible()
  await expect(log.locator('img')).toHaveCount(0)
  expect(alerts).toEqual([])
})

test('a suggestion opens its entry in Look up', async ({ page, isMobile }) => {
  await openSourcebooks(page, isMobile)
  await ask(page, 'Suggest a fiery ambush for a level 3 party')
  const suggestions = page.getByRole('list', { name: 'Suggestions' })
  const wisp = suggestions.getByRole('article', { name: 'Cinder Wisp' })
  await expect(wisp.getByText('Check against the page')).toBeVisible()
  await expectAccessible(page)
  await wisp.getByRole('button', { name: 'View entry' }).click()

  await expect(page.getByRole('tab', { name: 'Look up' })).toHaveAttribute('aria-selected', 'true')
  const card = page.getByRole('tabpanel', { name: 'Look up' }).getByRole('article', { name: 'Cinder Wisp' })
  await expect(card.getByText('Scanned text')).toBeVisible()
  await expect(card.locator('pre')).toContainText('Cinder Wisp')
  // Its kind has no Foundry form.
  await expect(card.getByRole('link', { name: 'Download for Foundry' })).toHaveCount(0)
})

test('a roll shows its row and source page, rolls again, and asks which table', async ({
  page,
  isMobile,
}) => {
  await openSourcebooks(page, isMobile)
  await ask(page, 'Roll on road encounters')
  const log = page.getByRole('log', { name: 'Conversation' })
  const rolls = log.getByRole('region', { name: 'Roll on Road Encounters' })
  await expect(rolls).toHaveCount(1)
  await expect(rolls.first().getByText('A cart with a broken wheel blocks the road.')).toBeVisible()
  await rolls.first().getByRole('button', { name: 'Show source page' }).click()
  await expectLoaded(rolls.first().getByRole('img', { name: 'The page of Road Encounters' }))
  await expectAccessible(page)

  await rolls.first().getByRole('button', { name: 'Roll again' }).click()
  await expect(rolls).toHaveCount(2)
  await expect(log.getByText('Roll again', { exact: true }).first()).toBeVisible()

  // A question back: pick one of the tables it offers.
  await ask(page, 'Which road table fits?')
  const question = log.getByRole('region', { name: 'Roll on a table' })
  await expect(question.getByText('Several tables fit. Which one should I roll on?')).toBeVisible()
  await expect(question.getByText('the dice column is unreadable')).toBeVisible()
  await question.getByRole('button', { name: /2\. Night Road Encounters/ }).click()
  await expect(log.getByText('Roll on “Night Road Encounters”')).toBeVisible()
  await expect(rolls).toHaveCount(3)
})

test('a DM adds a book and follows it until it is read', async ({ page, isMobile }, testInfo) => {
  test.setTimeout(60_000)
  const name = `Grimoire ${testInfo.project.name} ${Date.now().toString(36)}.pdf`
  // A small valid-looking PDF: its header, some padding, its trailer.
  const pdf = Buffer.concat([
    Buffer.from('%PDF-1.4\n'),
    Buffer.alloc(3 * 1024 * 1024, 0x20),
    Buffer.from('\n%%EOF\n'),
  ])
  await openSourcebooks(page, isMobile)
  await page.getByRole('tab', { name: 'Library' }).click()
  await expect(page.getByText(/PDF files of up to 64 MB each/)).toBeVisible()
  await expect(page.getByRole('link', { name: 'Download all for Foundry' })).toHaveAttribute(
    'href',
    '/api/v1/rag/foundry',
  )

  // Uploads on the loopback are quick: remember whether a progress bar ever showed.
  await page.evaluate(() => {
    window.__sawProgress = false
    new MutationObserver(() => {
      if (document.querySelector('progress')) window.__sawProgress = true
    }).observe(document.body, { childList: true, subtree: true, attributes: true })
  })
  await page.getByLabel('PDF files').setInputFiles({ name, mimeType: 'application/pdf', buffer: pdf })

  const uploads = page.getByRole('heading', { name: 'This visit’s uploads' }).locator('..')
  const row = uploads.getByRole('listitem').filter({ hasText: name })
  await expect(row.getByText('Done')).toBeVisible({ timeout: 20_000 })
  await expect(row.getByText('42 entries added')).toBeVisible()
  expect(await page.evaluate(() => window.__sawProgress)).toBe(true)
  await expectAccessible(page)

  // The list of added books comes from the server, so it survives a reload.
  await page.reload()
  await page.getByRole('tab', { name: 'Library' }).click()
  const jobs = page.getByRole('region', { name: 'Recently added books' })
  await expect(jobs.getByRole('listitem').filter({ hasText: name }).getByText('Done')).toBeVisible()

  // The same file name again is refused before anything is sent.
  await page.getByLabel('PDF files').setInputFiles({ name, mimeType: 'application/pdf', buffer: pdf })
  await expect(
    page.getByText('A book with this file name is already in the library. Rename the file to add it again.'),
  ).toBeVisible()
})
