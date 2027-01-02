import { randomUUID } from 'node:crypto'
import { access, mkdir, readFile, writeFile } from 'node:fs/promises'
import { join, resolve } from 'node:path'
import { crc32 } from 'node:zlib'

import { expect, expectAccessible, test } from './fixtures'
import { invitePlayer } from './players'

// The call itself is tested in crates/recorder against a stand-in for Discord. Here a recording is
// put where the bot leaves one, and the browser plays it.
const VOICE = resolve(import.meta.dirname, 'files/voice.ogg')

async function plantRecording(channel: string) {
  const id = randomUUID().replaceAll('-', '')
  const folder = join(process.env.LOREFORGE_E2E_DATA_DIR!, 'recordings', id)
  await mkdir(folder, { recursive: true })
  const voice = await readFile(VOICE)
  const tracks = []
  for (const [user, name] of [
    ['101', 'Mira'],
    ['102', 'Tobin'],
  ] as const) {
    await writeFile(join(folder, `${user}.ogg`), voice)
    tracks.push({ user, name, size: voice.length, crc32: crc32(voice), spoken_ms: 3000 })
  }
  await writeFile(
    join(folder, 'session.json'),
    JSON.stringify({
      id,
      server: { id: '1', name: 'The Thursday table' },
      channel: { id: '2', name: channel },
      started_at: Date.now() - 60_000,
      started_by: 'Mira',
      ended_at: Date.now() - 57_000,
      reason: 'stopped',
      duration_ms: 3000,
      tracks,
    }),
  )
  return folder
}

test('a DM listens to a recording, downloads it and deletes it', async ({ page }, testInfo) => {
  const channel = `Round table ${testInfo.project.name}`
  const folder = await plantRecording(channel)
  await page.goto('/recordings')
  const recording = page.getByRole('listitem').filter({ hasText: `${channel} on The Thursday table` })
  await recording.getByRole('button', { name: /^Listen to the recording/ }).click()
  await expectAccessible(page)

  // Jumping ahead needs the server to send a part of the file.
  const mira = recording.getByLabel('Play Mira')
  const part = page.waitForResponse((response) => response.url().endsWith('/tracks/101'))
  const played = await mira.evaluate(async (audio: HTMLAudioElement) => {
    audio.muted = true
    await audio.play()
    audio.currentTime = 2
    await new Promise((done) => audio.addEventListener('seeked', done, { once: true }))
    audio.pause()
    return { duration: audio.duration, at: audio.currentTime }
  })
  expect((await part).status()).toBe(206)
  expect(played.duration).toBeCloseTo(3, 1)
  expect(played.at).toBeGreaterThanOrEqual(2)

  const [track] = await Promise.all([
    page.waitForEvent('download'),
    recording.getByRole('link', { name: 'Download Tobin' }).click(),
  ])
  expect(track.suggestedFilename()).toMatch(/^Recording \d{4}-\d\d-\d\d \d\d-\d\d Tobin\.ogg$/)
  expect(await readFile(await track.path())).toEqual(await readFile(VOICE))
  const [all] = await Promise.all([
    page.waitForEvent('download'),
    recording.getByRole('link', { name: /^Download all files/ }).click(),
  ])
  expect(all.suggestedFilename()).toMatch(/\.zip$/)
  expect((await readFile(await all.path())).subarray(0, 2).toString()).toBe('PK')

  await recording.getByRole('button', { name: /^Delete the recording/ }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click()
  await expect(recording).toHaveCount(0)
  await expect(access(folder)).rejects.toThrow()
})

test('a player gets neither the page nor a file', async ({ page, browser, baseURL }, testInfo) => {
  const folder = await plantRecording(`Secret table ${testInfo.project.name}`)
  const { context } = await invitePlayer(
    page.request,
    browser,
    testInfo,
    baseURL!,
    `listener-${testInfo.project.name}`,
    'Listener',
  )
  const theirs = await context.newPage()
  await theirs.goto('/recordings')
  await expect(theirs.getByRole('heading', { level: 1 })).toBeVisible()
  await expect(theirs.getByText('Secret table')).toHaveCount(0)
  await expect(theirs.getByRole('link', { name: 'Recordings' })).toHaveCount(0)
  const id = folder.split(/[\\/]/).pop()!
  for (const path of ['', `/${id}/archive`, `/${id}/tracks/101`]) {
    const answer = await context.request.get(`/api/v1/recordings${path}`)
    expect(answer.status(), path).toBe(403)
  }
  await context.close()
})

test('the recorder card says how to make a bot, and refuses what is no token', async ({ page }) => {
  await page.goto('/admin/modules')
  const card = page.getByRole('region', { name: 'Discord recorder' })
  await expect(card.getByText('Ask everyone before you record.')).toBeVisible()
  await expect(card.getByRole('link', { name: 'Discord’s developer page' })).toHaveAttribute(
    'href',
    'https://discord.com/developers/applications',
  )
  await card.getByLabel('Bot token').fill('not a token')
  await card.getByRole('button', { name: 'Save and switch on' }).click()
  await expect(card.getByText(/That isn’t a bot token/)).toBeVisible()
  await expectAccessible(page)
})
