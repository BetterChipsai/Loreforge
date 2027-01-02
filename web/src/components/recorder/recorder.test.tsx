import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  RouterProvider,
} from '@tanstack/react-router'
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { RecorderModule, Recordings } from '@/api/recorder'
import { RecorderNavLink } from '@/components/nav/RecorderNavLink'

import { onlineRecorder, recorderModule, recording, recordings } from './fixtures'
import { RecorderCard } from './RecorderCard'
import { RecordingsPage } from './RecordingsPage'

const { GET, PUT, POST, DELETE, viewer } = vi.hoisted(() => ({
  GET: vi.fn(),
  PUT: vi.fn(),
  POST: vi.fn(),
  DELETE: vi.fn(),
  viewer: { scope: { key: 'dm', headers: {}, isDm: true, viewingAs: null as string | null } },
}))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, PUT, POST, DELETE },
}))
vi.mock('@/api/viewer', () => ({ useViewerScope: () => viewer.scope }))

const MODULE = '/api/v1/admin/modules/discord-recorder'
const TOKEN = 'a-bot-for-tests.SENTINEL.the-token-of-a-bot'
const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const refused = (status: number, code: string) => ({
  error: { error: { code, message: code, field: 'token' } },
  response: { ok: false, status } as Response,
})

function serve(module: RecorderModule, list: Recordings = recordings()) {
  GET.mockImplementation((path: string) => Promise.resolve(ok(path === MODULE ? module : list)))
}

function show(content: ReactNode) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const root = createRootRoute({ component: () => content })
  const routes = ['/recordings', '/admin/modules'].map((path) =>
    createRoute({ getParentRoute: () => root, path, component: () => null }),
  )
  const router = createRouter({
    routeTree: root.addChildren(routes),
    history: createMemoryHistory({ initialEntries: ['/'] }),
  })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router as never} />
    </QueryClientProvider>,
  )
  return client
}

beforeEach(() => {
  vi.clearAllMocks()
  viewer.scope = { key: 'dm', headers: {}, isDm: true, viewingAs: null }
})

describe('RecorderCard', () => {
  it('leads from no bot to a saved token, which then is nowhere on the page', async () => {
    const user = userEvent.setup()
    serve(recorderModule())
    PUT.mockResolvedValue(ok(onlineRecorder({ servers: [] })))
    const client = show(<RecorderCard />)

    const portal = await screen.findByRole('link', { name: 'Discord’s developer page' })
    expect(portal).toHaveAttribute('href', 'https://discord.com/developers/applications')
    expect(screen.queryByRole('switch')).not.toBeInTheDocument()
    expect(screen.getByText(/Ask everyone before you record/)).toBeInTheDocument()

    const save = screen.getByRole('button', { name: 'Save and switch on' })
    expect(save).toBeDisabled()
    await user.type(screen.getByLabelText('Bot token'), `  ${TOKEN} `)
    serve(onlineRecorder({ servers: [] }))
    await user.click(save)

    expect(await screen.findByText('The token ending in wxyz is saved.')).toBeInTheDocument()
    expect(PUT).toHaveBeenCalledExactlyOnceWith(MODULE, { body: { token: TOKEN } })
    expect(screen.getByRole('switch', { name: 'Record on Discord' })).toHaveAttribute('aria-checked', 'true')
    expect(screen.getByText('Scribe')).toBeInTheDocument()
    expect(document.body.innerHTML).not.toContain('SENTINEL')
    await waitFor(() => expect(client.getMutationCache().getAll()).toEqual([]))
  })

  it('asks for https before the steps where a token can’t be saved', async () => {
    vi.stubGlobal('isSecureContext', false)
    serve(recorderModule())
    show(<RecorderCard />)

    expect(await screen.findByText(/Set up https for this wiki first/)).toBeInTheDocument()
    expect(screen.queryByLabelText('Bot token')).not.toBeInTheDocument()
    vi.unstubAllGlobals()
  })

  it('says why a token isn’t taken, and empties the field', async () => {
    const user = userEvent.setup()
    serve(recorderModule())
    PUT.mockResolvedValue(refused(422, 'recorder_token_refused'))
    show(<RecorderCard />)
    const field = await screen.findByLabelText('Bot token')
    await user.type(field, `${TOKEN}{Enter}`)
    expect(await screen.findByText(/Discord doesn’t accept this token/)).toBeInTheDocument()
    expect(field).toHaveValue('')
    expect(field).toHaveAccessibleDescription(/Discord doesn’t accept this token/)
  })

  it('opens the invitation on the server with the click that opens it on Discord', async () => {
    const user = userEvent.setup()
    serve(onlineRecorder({ servers: [] }))
    POST.mockResolvedValue(ok(undefined))
    show(<RecorderCard />)
    expect(await screen.findByText('The bot isn’t on a server yet.')).toBeInTheDocument()
    const link = screen.getByRole('link', { name: 'Invite to Discord' })
    expect(link).toHaveAttribute('href', 'https://discord.com/oauth2/authorize?client_id=901')
    expect(link).toHaveAttribute('target', '_blank')
    link.addEventListener('click', (event) => event.preventDefault())
    await user.click(link)
    expect(POST).toHaveBeenCalledExactlyOnceWith(`${MODULE}/invitation`)

    await user.click(screen.getByRole('button', { name: 'Copy link' }))
    expect(await screen.findByRole('button', { name: 'Link copied' })).toBeInTheDocument()
    expect(await navigator.clipboard.readText()).toBe('https://discord.com/oauth2/authorize?client_id=901')
    expect(POST).toHaveBeenCalledTimes(2)
    expect(screen.queryByLabelText('Invitation link')).not.toBeInTheDocument()

    // The other ways to open or copy a link.
    fireEvent(link, new MouseEvent('auxclick', { button: 1, bubbles: true }))
    fireEvent.contextMenu(link)
    await waitFor(() => expect(POST).toHaveBeenCalledTimes(4))
  })

  it('shows the invitation’s link where it can’t be copied', async () => {
    const user = userEvent.setup()
    serve(onlineRecorder({ servers: [] }))
    POST.mockResolvedValue(ok(undefined))
    vi.spyOn(navigator.clipboard, 'writeText').mockRejectedValueOnce(new Error('denied'))
    show(<RecorderCard />)
    await user.click(await screen.findByRole('button', { name: 'Copy link' }))
    expect(await screen.findByLabelText('Invitation link')).toHaveValue(
      'https://discord.com/oauth2/authorize?client_id=901',
    )
  })

  it('takes the bot off a server after asking', async () => {
    const user = userEvent.setup()
    serve(onlineRecorder())
    DELETE.mockResolvedValue(ok(undefined))
    show(<RecorderCard />)
    await user.click(await screen.findByRole('button', { name: 'Remove the bot from The table' }))
    const dialog = await screen.findByRole('dialog', { name: 'Remove the bot from The table?' })
    await user.click(within(dialog).getByRole('button', { name: 'Remove' }))
    await waitFor(() =>
      expect(DELETE).toHaveBeenCalledWith(`${MODULE}/servers/{server}`, {
        params: { path: { server: '100' } },
      }),
    )
    expect(await screen.findByText('The bot isn’t on a server yet.')).toBeInTheDocument()
    expect(screen.getByRole('heading', { name: 'Discord servers' })).toHaveFocus()
  })

  it.each([
    [{ state: 'unreachable' as const }, /Discord can’t be reached right now/],
    [{ state: 'token_refused' as const }, /doesn’t accept the bot’s token any more/],
    [{ lastFailure: 'no_udp' as const }, /no sound reaches this server/],
    [{ servers: [{ id: '1', name: 'X', commands: false }] }, /\/record doesn’t work here yet/],
    [{ turnedAway: { name: 'Strangers', at: 1_798_831_842_000 } }, /Strangers/],
    [{ invitingUntil: 1_798_831_842_000 }, /can be added to a server until/],
  ])('tells what is the matter: %o', async (change, text) => {
    serve(onlineRecorder(change))
    show(<RecorderCard />)
    expect(await screen.findByText(text)).toBeInTheDocument()
  })

  it('asks for the token again when the saved one can’t be read', async () => {
    serve(recorderModule({ enabled: true, state: 'token_unreadable' }))
    show(<RecorderCard />)
    expect(await screen.findByText(/The saved token can’t be read/)).toBeInTheDocument()
    expect(screen.getByLabelText('Bot token')).toBeInTheDocument()
  })
})

describe('RecordingsPage', () => {
  it('plays, downloads and deletes a recording', async () => {
    const user = userEvent.setup()
    serve(onlineRecorder(), recordings({ recordings: [recording({ ended: 'lost' })] }))
    DELETE.mockResolvedValue(ok(undefined))
    show(<RecordingsPage />)
    expect(await screen.findByText(/3 hr 12 min · 2 people · 150 MB/)).toBeInTheDocument()
    expect(screen.getByText('Game night')).toBeInTheDocument()
    expect(screen.getByText(/connection to Discord was lost/)).toBeInTheDocument()

    const one = '/api/v1/recordings/0193f0c2-a8e7-7d10-b5c1-e0a1b2c3d4e5'
    const all = screen.getByRole('link', { name: /Download all files of the recording/ })
    expect(all).toHaveAttribute('href', `${one}/archive`)
    expect(all).toHaveAttribute('download', 'Recording 2027-01-01 20-15.zip')
    expect(document.querySelector('audio')).toBeNull()
    await user.click(screen.getByRole('button', { name: /Listen to the recording/ }))
    const player = screen.getByLabelText('Play Mira')
    expect(player).toHaveAttribute('src', `${one}/tracks/1`)
    expect(player).toHaveAttribute('preload', 'none')
    const track = screen.getByRole('link', { name: 'Download Tobin' })
    expect(track).toHaveAttribute('href', `${one}/tracks/2`)
    expect(track).toHaveAttribute('download', 'Recording 2027-01-01 20-15 Tobin.ogg')

    await user.click(screen.getByRole('button', { name: /Delete the recording/ }))
    const dialog = await screen.findByRole('dialog', { name: 'Delete this recording?' })
    serve(onlineRecorder(), recordings())
    await user.click(within(dialog).getByRole('button', { name: 'Delete' }))
    expect(await screen.findByText('The recording was deleted.')).toBeInTheDocument()
    expect(DELETE).toHaveBeenCalledExactlyOnceWith('/api/v1/recordings/{id}', {
      params: { path: { id: '0193f0c2-a8e7-7d10-b5c1-e0a1b2c3d4e5' } },
    })
    expect(await screen.findByText(/No recordings yet/)).toBeInTheDocument()
    expect(screen.getByRole('heading', { level: 1 })).toHaveFocus()
  })

  it.each([
    [true, 'The recording ended. You can listen to it below.'],
    [false, 'The recording ended. If nobody spoke, nothing was kept.'],
  ])('shows the recording that runs and stops it (kept: %s)', async (kept, text) => {
    const user = userEvent.setup()
    const live = {
      id: '0193f0c2-a8e7-7d10-b5c1-e0a1b2c3d4e5',
      state: 'recording' as const,
      server: 'The table',
      channel: 'Game night',
      startedAt: 1_798_831_842_000,
      people: 2,
      speakers: [{ id: '1', name: 'Mira', spokenMs: 61_000 }],
    }
    serve(onlineRecorder(), recordings({ live }))
    POST.mockResolvedValue(ok(undefined))
    show(<RecordingsPage />)
    const now = await screen.findByRole('region', { name: 'Recording now' })
    expect(within(now).getByText(/2 people in the channel/)).toBeInTheDocument()
    expect(within(now).getByText('spoke for 1 min')).toBeInTheDocument()
    serve(onlineRecorder(), recordings({ recordings: kept ? [recording({ id: live.id })] : [] }))
    await user.click(within(now).getByRole('button', { name: 'Stop recording' }))
    expect(POST).toHaveBeenCalledExactlyOnceWith('/api/v1/recordings/stop')
    // The button is gone, so the page says what happened and takes the focus.
    await waitFor(() => expect(now).not.toBeInTheDocument())
    expect(screen.getByRole('status')).toHaveTextContent(text)
    expect(screen.getByRole('heading', { level: 1 })).toHaveFocus()
  })

  it('keeps the recordings and points to the switch while the recorder is off', async () => {
    serve(recorderModule({ hasRecordings: true }), recordings({ enabled: false, recordings: [recording()] }))
    show(<RecordingsPage />)
    expect(await screen.findByText(/The Discord recorder is switched off/)).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Go to Modules' })).toHaveAttribute('href', '/admin/modules')
    expect(screen.getByRole('button', { name: /Listen to the recording/ })).toBeInTheDocument()
  })
})

describe('RecorderNavLink', () => {
  it.each([
    ['on', recorderModule({ enabled: true }), 1],
    ['off with recordings', recorderModule({ hasRecordings: true }), 1],
    ['off', recorderModule(), 0],
  ])('shows while there is something to see: %s', async (_name, module, count) => {
    serve(module)
    show(<RecorderNavLink />)
    await waitFor(() => expect(GET).toHaveBeenCalled())
    if (count === 1) {
      expect(await screen.findByRole('link', { name: 'Recordings' })).toHaveAttribute('href', '/recordings')
    } else {
      await Promise.resolve()
      expect(screen.queryByRole('link')).not.toBeInTheDocument()
    }
  })

  it('doesn’t ask for anything in a player’s view', () => {
    viewer.scope = { key: 'p1', headers: {}, isDm: false, viewingAs: 'p1' }
    serve(onlineRecorder())
    show(<RecorderNavLink />)
    expect(GET).not.toHaveBeenCalled()
    expect(screen.queryByRole('link')).not.toBeInTheDocument()
  })
})
