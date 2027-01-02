import { readFile } from 'node:fs/promises'

import type { Page } from '@playwright/test'

import { expect, expectAccessible, test } from '../e2e/fixtures'
import { invitePlayer } from '../e2e/players'
import { expectNoHorizontalScroll } from './helpers'

// ADR-164: a DM adds the recordings of a session, one file for each player, and reads the transcript.
// The fake service (fake-speech.mjs) "hears" the lines a test writes into a file.

interface Said {
  start_ms: number
  end_ms: number
  text: string
}

/** A WAV file of 8 s that a browser can play, with what is said in it after the sound. */
function recording(name: string, said: Said[], extra = '') {
  const rate = 8000
  const sound = Buffer.alloc(rate * 8, 128)
  for (let at = 0; at < sound.length; at++) {
    sound[at] = 128 + Math.round(30 * Math.sin((at * 2 * Math.PI * 220) / rate))
  }
  const header = Buffer.alloc(44)
  header.set(Buffer.from('RIFF'), 0)
  header.writeUInt32LE(36 + sound.length, 4)
  header.set(Buffer.from('WAVEfmt '), 8)
  header.writeUInt32LE(16, 16)
  header.writeUInt16LE(1, 20)
  header.writeUInt16LE(1, 22)
  header.writeUInt32LE(rate, 24)
  header.writeUInt32LE(rate, 28)
  header.writeUInt16LE(1, 32)
  header.writeUInt16LE(8, 34)
  header.set(Buffer.from('data'), 36)
  header.writeUInt32LE(sound.length, 40)
  const words = Buffer.from(`${extra}SPOKEN:${JSON.stringify(said)}`)
  return { name, mimeType: 'audio/wav', buffer: Buffer.concat([header, sound, words]) }
}

const said = (start: number, text: string): Said => ({ start_ms: start, end_ms: start + 900, text })

const spokenLines = (page: Page) => page.getByRole('region', { name: 'What was said' }).getByRole('listitem')

test('a DM turns a session’s recordings into a transcript; players learn nothing of it', async ({
  page,
  browser,
  isMobile,
}, testInfo) => {
  test.setTimeout(120_000)
  const run = `${testInfo.project.name}${Date.now().toString(36)}`
  const origin = new URL(String(testInfo.project.use.baseURL)).origin
  const headers = { Origin: origin }
  const universe = (await (
    await page.request.post('/api/v1/universes', {
      data: { name: `Table ${run}`, audience: { kind: 'allPlayers' } },
      headers,
    })
  ).json()) as { id: string }
  const logTitle = `Session 7 ${run}`
  const log = await page.request.post('/api/v1/pages', {
    data: { universeId: universe.id, title: logTitle, kind: 'sessionLog', audience: { kind: 'allPlayers' } },
    headers,
  })
  expect(log.ok(), await log.text()).toBe(true)
  const { id: logId } = (await log.json()) as { id: string }

  // From the session log to a new transcript that has its title.
  await page.goto(`/p/${logId}`)
  await page.getByRole('link', { name: 'Add recordings' }).click()
  await expect(page.getByRole('textbox', { name: 'Title' })).toHaveValue(logTitle)
  await expect(page.getByRole('combobox', { name: 'Session log' })).toHaveValue(logId)
  await expectAccessible(page)
  await page.getByRole('button', { name: 'Create transcript' }).click()
  await expect(page.getByRole('heading', { level: 1, name: logTitle })).toBeVisible()
  await expect(page).toHaveURL(/\/transcripts\?t=[0-9a-f-]{36}$/)
  const id = new URL(page.url()).searchParams.get('t')!

  // Three files: two are transcribed, one isn't a recording.
  await page
    .getByLabel('Choose files')
    .setInputFiles([
      recording('1-mira.wav', [said(500, `The lighthouse is dark ${run}.`), said(3000, 'I go first.')]),
      recording('2-tobin.wav', [said(1800, 'I light a torch.')], 'NO-GPU-MEMORY'),
      { name: 'notes.wav', mimeType: 'audio/wav', buffer: Buffer.from('not a recording') },
    ])
  await page.getByRole('textbox', { name: 'Who speaks in 1-mira.wav' }).fill('Mira')
  await page.getByRole('textbox', { name: 'Who speaks in 2-tobin.wav' }).fill('Tobin')
  await expectAccessible(page)
  await expectNoHorizontalScroll(page)
  await page.getByRole('button', { name: 'Add 3 recordings' }).click()
  await expect(page.getByText(/That isn’t a recording/)).toBeVisible()
  await page.getByRole('button', { name: 'Leave out notes.wav' }).click()

  // Mira's text appears by itself; Tobin's file failed and is tried again.
  await expect(spokenLines(page)).toHaveCount(2, { timeout: 30_000 })
  await expect(page.getByText(/too little free memory/)).toBeVisible({ timeout: 30_000 })
  await page.getByRole('button', { name: 'Transcribe Tobin again' }).click()
  await expect(spokenLines(page)).toHaveCount(3, { timeout: 30_000 })
  await expect(spokenLines(page)).toContainText([
    `The lighthouse is dark ${run}.`,
    'I light a torch.',
    'I go first.',
  ])
  await expect(page.getByText(/^The recording is deleted on /)).toHaveCount(2)
  await expectAccessible(page)
  await expectNoHorizontalScroll(page)

  // A line plays from where it was said.
  await page.getByRole('button', { name: 'Play Tobin from 0:00:01' }).click()
  const player = page.getByLabel('Recording of Tobin', { exact: true })
  await expect
    .poll(() => player.evaluate((audio: HTMLAudioElement) => audio.currentTime), { timeout: 10_000 })
    .toBeGreaterThan(1.7)
  await player.evaluate((audio: HTMLAudioElement) => audio.pause())
  // The player stays at the foot of the window, and what gets the focus isn't under it.
  for (const button of await page.getByRole('button', { name: /^(Play|Correct|Delete)/ }).all()) {
    await button.focus()
    const covered = await button.evaluate((element) => {
      const bar = document.querySelector('[data-page-player]')!.getBoundingClientRect()
      const own = element.getBoundingClientRect()
      return own.bottom > bar.top && own.top < bar.bottom
    })
    expect(covered, (await button.getAttribute('aria-label')) ?? 'a button').toBe(false)
  }
  // The whole page at once: axe measures a button that is half scrolled away as a small one.
  const size = page.viewportSize()!
  const height = await page.evaluate(() => document.documentElement.scrollHeight)
  await page.setViewportSize({ width: size.width, height })
  await expectAccessible(page)
  await page.setViewportSize(size)

  // Correct a line, find it, and save everything as text.
  await spokenLines(page).nth(1).getByRole('button', { name: 'Correct this line of Tobin' }).click()
  await page.getByRole('textbox', { name: 'What Tobin said' }).fill('I light two torches.')
  await page
    .getByRole('region', { name: 'What was said' })
    .getByRole('button', { name: 'Save', exact: true })
    .click()
  await expect(spokenLines(page).nth(1)).toContainText('I light two torches.')
  await page.reload()
  await expect(spokenLines(page).nth(1)).toContainText('I light two torches.')
  await page.getByRole('searchbox', { name: 'Search in this transcript' }).fill('torch')
  await expect(spokenLines(page)).toHaveCount(1)
  const [download] = await Promise.all([
    page.waitForEvent('download'),
    page.getByRole('button', { name: 'Save as text file' }).click(),
  ])
  expect(download.suggestedFilename()).toBe(`${logTitle}.txt`)
  expect(await readFile(await download.path(), 'utf8')).toContain('[0:00:01] Tobin: I light two torches.')

  // Keeping the recordings.
  await page.getByRole('button', { name: 'Edit', exact: true }).click()
  await page.getByRole('checkbox', { name: 'Keep the recordings' }).check()
  await expectAccessible(page)
  await page.getByRole('dialog').getByRole('button', { name: 'Save' }).click()
  await expect(page.getByText('The recording is kept.')).toHaveCount(2)

  // A player has neither the page nor the button, and the server says no more than "not found".
  const player1 = await invitePlayer(page.request, browser, testInfo, origin, `ear${run}`.slice(0, 30), 'Ear')
  const theirs = await player1.context.newPage()
  await theirs.goto(`/p/${logId}`)
  await expect(theirs.getByRole('heading', { level: 1, name: logTitle })).toBeVisible()
  await expect(theirs.getByRole('link', { name: 'Transcript', exact: true })).toHaveCount(0)
  await expect(theirs.getByRole('link', { name: 'Transcripts' })).toHaveCount(0)
  await theirs.goto(`/transcripts?t=${id}`)
  await expect(theirs).toHaveURL(`${origin}/`)
  const refused = await player1.context.request.get(`/api/v1/transcripts/${id}`)
  const unknown = await player1.context.request.get(
    '/api/v1/transcripts/0190a3b4-0000-7000-8000-000000000009',
  )
  expect(refused.status()).toBe(unknown.status())
  expect(await refused.text()).not.toContain(run)
  await player1.context.close()

  // The sidebar leads to all transcripts, and the session log to this one.
  await page.goto('/')
  if (isMobile) await page.getByRole('button', { name: 'Open navigation' }).click()
  await page.getByRole('link', { name: 'Transcripts' }).click()
  const all = page.getByRole('list', { name: 'All transcripts' })
  await expect(all.getByRole('link', { name: logTitle })).toBeVisible()
  await expectAccessible(page)
  await expectNoHorizontalScroll(page)
  await page.goto(`/p/${logId}`)
  await page.getByRole('link', { name: 'Transcript', exact: true }).click()
  await page.getByRole('button', { name: 'Delete', exact: true }).click()
  await page.getByRole('button', { name: 'Delete transcript' }).click()
  await expect(page).toHaveURL(`${origin}/transcripts`)
  await expect(page.getByRole('heading', { level: 1, name: 'Transcripts' })).toBeVisible()
  await expect(page.getByRole('main').getByRole('link', { name: logTitle })).toHaveCount(0)
})
