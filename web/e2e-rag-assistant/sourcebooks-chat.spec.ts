import { expect, expectAccessible, test } from '../e2e/fixtures'
import { ask, openAssistantFromNav, startChat } from '../e2e-assistant/helpers'

// ADR-154: Sourcebooks in the DM's Assistant. The fake Ollama calls `lookup_rules` and
// `ask_sourcebooks`; the server runs them against the fake RAG service and stores the results as
// cards on the steps. The Sourcebooks page, with the Assistant set up, has no Ask tab.

const ENTITY = 'example-bestiary-a34e3167-creature-ash-wyrmling-p12'

test('the DM looks something up in the Assistant, opens the entry, and rolls twice from a card', async ({
  page,
  isMobile,
}) => {
  test.setTimeout(120_000)
  await openAssistantFromNav(page, isMobile)
  await startChat(page, isMobile)

  // A lookup: a step line and a card with the statblock.
  await ask(page, 'rules ash wyrmling')
  await expect(page.getByText('Looked something up in Sourcebooks')).toBeVisible({ timeout: 20_000 })
  const result = page.getByRole('region', { name: 'Sourcebooks result' })
  await expect(result).toBeVisible()
  const entry = result.getByRole('article', { name: 'Ash Wyrmling' })
  await expect(entry.locator('pre')).toContainText('Armor Class 14 (natural armor)')
  await expect(page.getByText('Sourcebooks answered.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Send' })).toBeVisible()
  await expectAccessible(page)

  // The card survives a reload (it is stored on the step).
  await page.reload()
  await expect(page.getByRole('region', { name: 'Sourcebooks result' }).getByRole('article')).toBeVisible()

  // "Show the whole entry" or a candidate opens the Sourcebooks page on Look up.
  await page.goto(`/sourcebooks?entity=${ENTITY}`)
  await expect(page.getByRole('heading', { level: 1, name: 'Sourcebooks' })).toBeVisible()
  await expect(page.getByRole('tab', { name: 'Look up' })).toHaveAttribute('aria-selected', 'true')
  await expect(page.getByRole('article', { name: 'Ash Wyrmling' })).toBeVisible()
  // With the Assistant set up there is no Ask tab, only a pointer to it.
  await expect(page.getByRole('tab', { name: 'Ask' })).toHaveCount(0)
  await expect(page.getByRole('link', { name: 'Open the Assistant' })).toBeVisible()
  await expectAccessible(page)

  // A roll: the card has Roll again, which sends the command as the next message.
  await openAssistantFromNav(page, isMobile)
  await startChat(page, isMobile)
  await ask(page, 'rollrules')
  const rolls = page.getByRole('region', { name: 'Sourcebooks result' })
  await expect(rolls).toHaveCount(1, { timeout: 20_000 })
  await expect(page.getByText('Sourcebooks answered.')).toBeVisible()
  await rolls.getByRole('button', { name: 'Roll again' }).click()
  await expect(page.getByRole('region', { name: 'Sourcebooks result' })).toHaveCount(2, {
    timeout: 20_000,
  })
  await expect(page.getByText('roll again', { exact: true })).toBeVisible()
})
