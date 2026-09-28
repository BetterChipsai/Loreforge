import type { APIRequestContext, Browser, BrowserContext, TestInfo } from '@playwright/test'

import { expect, PASSWORD } from './fixtures'

export interface Player {
  context: BrowserContext
  name: string
}

/** A player who joined by invite (the invite screens have their own test). */
export async function invitePlayer(
  api: APIRequestContext,
  browser: Browser,
  testInfo: TestInfo,
  origin: string,
  username: string,
  name: string,
): Promise<Player> {
  const invite = (await (
    await api.post('/api/v1/invites', { data: {}, headers: { Origin: origin } })
  ).json()) as {
    url: string
  }
  const token = invite.url.split('#token=')[1]
  const context = await browser.newContext({
    ...testInfo.project.use,
    storageState: { cookies: [], origins: [] },
  })
  const accepted = await context.request.post('/api/v1/invites/accept', {
    data: { token, username, displayName: name, password: PASSWORD },
    headers: { Origin: origin },
  })
  expect(accepted.ok(), await accepted.text()).toBe(true)
  return { context, name }
}
