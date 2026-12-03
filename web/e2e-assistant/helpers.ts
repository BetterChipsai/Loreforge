import type { APIRequestContext, Page } from '@playwright/test'

import { expect } from '../e2e/fixtures'

/** The fake Ollama's address (the config puts it in the environment). */
const fake = process.env.LOREFORGE_E2E_ASSISTANT_FAKE ?? 'http://127.0.0.1:18481'

interface ModelRequest {
  messages: Array<{ role: string; content: string }>
  /** The tools the server offered the model (Ollama's function format). */
  tools?: Array<{ function?: { name?: string } }>
}

/** Everything the server sent the model since the last `forgetModelRequests`. */
export async function modelRequests(request: APIRequestContext): Promise<ModelRequest[]> {
  const response = await request.get(`${fake}/__requests`)
  expect(response.ok()).toBe(true)
  return (await response.json()) as ModelRequest[]
}

export async function forgetModelRequests(request: APIRequestContext): Promise<void> {
  const response = await request.delete(`${fake}/__requests`)
  expect(response.status()).toBe(204)
}

export interface World {
  universeId: string
  visible: { id: string; title: string }
  secret: { id: string; title: string }
  /** The word only the visible page's open text holds. */
  openWord: string
  /** The word only the DM-only page holds. */
  secretWord: string
  /** The first word of a question that finds the visible page (the fake searches for it). */
  visibleToken: string
  /** The same for the DM-only page. */
  secretToken: string
}

function text(words: string) {
  return { type: 'doc', content: [{ type: 'paragraph', content: [{ type: 'text', text: words }] }] }
}

/** A universe for all players with one open page, and a page only the DM may see. */
export async function buildWorld(api: APIRequestContext, origin: string, run: string): Promise<World> {
  const headers = { Origin: origin }
  const visibleToken = `goose${run}`
  const secretToken = `vault${run}`
  const openWord = `lanterns${run}`
  const secretWord = `smuggler${run}`
  const universe = (await (
    await api.post('/api/v1/universes', {
      data: { name: `Aldermoor ${run}`, audience: { kind: 'allPlayers' } },
      headers,
    })
  ).json()) as { id: string }
  const make = async (title: string, audience: { kind: string }, words: string) => {
    const created = await api.post('/api/v1/pages', {
      data: { universeId: universe.id, title, audience, body: text(words) },
      headers,
    })
    expect(created.ok(), await created.text()).toBe(true)
    return { id: ((await created.json()) as { id: string }).id, title }
  }
  const visible = await make(
    `The ${visibleToken} inn`,
    { kind: 'allPlayers' },
    `A warm inn with ${openWord}.`,
  )
  const secret = await make(`The ${secretToken} ledger`, { kind: 'dm' }, `The innkeeper is a ${secretWord}.`)
  return { universeId: universe.id, visible, secret, openWord, secretWord, visibleToken, secretToken }
}

/** Takes a page out of the players' view. */
export async function hidePage(api: APIRequestContext, origin: string, id: string): Promise<void> {
  const current = (await (await api.get(`/api/v1/pages/${id}`)).json()) as { dm: { version: number } }
  const hidden = await api.patch(`/api/v1/pages/${id}`, {
    data: { version: current.dm.version, audience: { kind: 'dm' } },
    headers: { Origin: origin },
  })
  expect(hidden.ok(), await hidden.text()).toBe(true)
}

/** Waits until a player's search finds a page (the derived index catches up after a publish). */
export async function waitForSearch(player: APIRequestContext, word: string, title: string): Promise<void> {
  await expect
    .poll(
      async () => (await (await player.get(`/api/v1/search?q=${word}&mode=full`)).text()).includes(title),
      {
        timeout: 15_000,
      },
    )
    .toBe(true)
}

/** The sidebar's Assistant entry (in the drawer on phones). */
export async function openAssistantFromNav(page: Page, isMobile: boolean): Promise<void> {
  await page.goto('/')
  if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
  await page.getByRole('link', { name: 'Assistant' }).click()
  await expect(page.getByRole('heading', { level: 1, name: 'Assistant' })).toBeVisible()
}

/** On phones the list and the thread take turns: a new chat is opened from the list. */
export async function startChat(page: Page, isMobile: boolean): Promise<void> {
  if (isMobile) await page.getByRole('button', { name: 'New chat', exact: true }).first().click()
  await expect(page.getByRole('textbox', { name: 'Your message' })).toBeVisible()
}

export async function ask(page: Page, question: string): Promise<void> {
  const box = page.getByRole('textbox', { name: 'Your message' })
  await box.fill(question)
  await box.press('Enter')
}

/** The page never scrolls sideways. */
export async function expectNoHorizontalScroll(page: Page): Promise<void> {
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  )
  expect(overflow).toBeLessThanOrEqual(0)
}

/** The confirm card in the chat (it is an article named for what it waits for). */
export function confirmCard(page: Page) {
  return page.getByRole('article', { name: 'Waiting for your confirmation' })
}

/** The audience kind the DM sees on a page, read from the API. */
export async function pageAudience(api: APIRequestContext, id: string): Promise<string> {
  const response = await api.get(`/api/v1/pages/${id}`)
  expect(response.ok()).toBe(true)
  return ((await response.json()) as { dm: { audience: { kind: string } } }).dm.audience.kind
}
