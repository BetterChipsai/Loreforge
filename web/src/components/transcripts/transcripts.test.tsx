import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import {
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  Outlet,
  RouterProvider,
} from '@tanstack/react-router'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { type ReactNode } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import type { Recording, Transcript, TranscriptLine, Transcripts } from '@/api/transcripts'
import { scopeFor, type ViewerScope } from '@/api/viewer'
import { TranscriptsNavLink } from '@/components/nav/TranscriptsNavLink'

import { LINES_AT_ONCE } from './Lines'
import { SessionTranscript } from './SessionTranscript'
import { TranscriptList } from './TranscriptList'
import { TranscriptPage } from './TranscriptPage'

const { GET, POST, PUT, DELETE, viewer } = vi.hoisted(() => ({
  GET: vi.fn(),
  POST: vi.fn(),
  PUT: vi.fn(),
  DELETE: vi.fn(),
  viewer: { scope: null as ViewerScope | null },
}))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, POST, PUT, DELETE },
}))
vi.mock('@/api/viewer', async (original) => ({
  ...(await original<typeof import('@/api/viewer')>()),
  useViewerScope: () => viewer.scope,
}))

const ok = (data: unknown, status = 200) => ({ data, response: { ok: true, status } })
const fail = (status: number, code: string) => ({
  error: { error: { code, message: code } },
  response: { ok: false, status, headers: new Headers() },
})

const LOG = { id: '0190a3b4-0000-7000-8000-000000000001', title: 'Session 4' }
const UNIVERSE = { id: '0190a3b4-0000-7000-8000-0000000000a1', name: 'Ashfall' }

const recording = (id: string, speaker: string, extra: Partial<Recording> = {}): Recording => ({
  id,
  speaker,
  fileName: `${speaker.toLowerCase()}.ogg`,
  status: 'done',
  problem: null,
  positionMs: 3_600_000,
  durationMs: 3_600_000,
  hasAudio: true,
  audioUntil: Date.UTC(2027, 0, 9, 12),
  ...extra,
})
const line = (recordingId: string, seq: number, startMs: number, text: string): TranscriptLine => ({
  recordingId,
  seq,
  startMs,
  endMs: startMs + 900,
  text,
  edited: false,
})

let transcript: Transcript
let overview: Transcripts

function server() {
  GET.mockImplementation((path: string) => {
    if (path === '/api/v1/transcripts') return Promise.resolve(ok(overview))
    if (path === '/api/v1/transcripts/{id}') return Promise.resolve(ok(transcript))
    if (path === '/api/v1/universes') return Promise.resolve(ok([UNIVERSE]))
    if (path === '/api/v1/universes/{id}/pages') return Promise.resolve(ok([LOG]))
    return Promise.reject(new Error(`unexpected GET ${path}`))
  })
}

beforeEach(() => {
  vi.clearAllMocks()
  viewer.scope = scopeFor({ id: 'dm1', role: 'dm' }, null)
  transcript = {
    id: 't1',
    title: 'The lighthouse',
    page: LOG,
    language: 'de',
    keepAudio: false,
    createdAt: Date.UTC(2027, 0, 2),
    status: 'done',
    durationMs: 3_600_000,
    recordings: [recording('m', 'Mira'), recording('t', 'Tobin')],
    lines: [
      line('m', 0, 1_000, 'Ich gehe vor.'),
      line('m', 1, 3_000, 'Leise.'),
      line('t', 0, 4_000, 'Ich komme mit.'),
    ],
  }
  overview = {
    module: { state: 'ready', gpu: true, maxUploadBytes: 1024 ** 3 },
    transcripts: [transcript],
  }
  server()
})
afterEach(() => vi.unstubAllGlobals())

async function show(children: ReactNode) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const root = createRootRoute({ component: Outlet })
  const routes = ['/', '/transcripts', '/admin/modules', '/p/$pageId/{-$slug}'].map((path) =>
    createRoute({ getParentRoute: () => root, path, component: () => (path === '/' ? children : null) }),
  )
  const router = createRouter({
    routeTree: root.addChildren(routes),
    history: createMemoryHistory({ initialEntries: ['/'] }),
  })
  await act(() => router.load())
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return userEvent.setup()
}

const list = (extra: Partial<Parameters<typeof TranscriptList>[0]> = {}) => (
  <TranscriptList creating={false} onCreate={vi.fn()} onCancel={vi.fn()} onCreated={vi.fn()} {...extra} />
)
const page = (onDeleted = vi.fn()) => <TranscriptPage id="t1" onDeleted={onDeleted} />

describe('the list of transcripts', () => {
  it('shows each with its length and how far it is', async () => {
    overview.transcripts = [
      transcript,
      {
        ...transcript,
        id: 't2',
        title: 'Session 5',
        status: 'working',
        recordings: [recording('a', 'Mira'), recording('b', 'Tobin', { status: 'running' })],
      },
      { ...transcript, id: 't3', title: 'Session 6', status: 'empty', durationMs: null, recordings: [] },
    ]
    await show(list())
    const items = within(await screen.findByRole('list', { name: 'All transcripts' })).getAllByRole(
      'listitem',
    )
    expect(items[0]).toHaveTextContent('1:00:00 · 2 recordings')
    expect(items[1]).toHaveTextContent('1 of 2 recordings transcribed')
    expect(items[2]).toHaveTextContent('No recordings yet')
  })

  it('offers a new one only while the module is there, and says what to do otherwise', async () => {
    overview.module.state = 'notInstalled'
    await show(list())
    expect(await screen.findByText(/isn’t installed/)).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Install it under Modules' })).toHaveAttribute(
      'href',
      '/admin/modules',
    )
    expect(screen.queryByRole('button', { name: 'New transcript' })).not.toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'The lighthouse' })).toBeInTheDocument()
  })

  it('starts a transcript for a session log, called like it', async () => {
    const onCreated = vi.fn()
    POST.mockResolvedValue(ok({ ...transcript, id: 't9' }, 201))
    const user = await show(list({ creating: true, page: LOG.id, onCreated }))
    await waitFor(() => expect(screen.getByLabelText('Title')).toHaveValue('Session 4'))
    await user.click(screen.getByRole('radio', { name: 'German' }))
    await user.click(screen.getByRole('button', { name: 'Create transcript' }))
    await waitFor(() => expect(onCreated).toHaveBeenCalledWith('t9'))
    expect(POST.mock.calls[0]?.[1]).toMatchObject({
      body: { title: 'Session 4', pageId: LOG.id, language: 'de' },
    })
  })
})

describe('a transcript', () => {
  it('reads like a play: a name once for what someone says in a row', async () => {
    await show(page())
    const said = await screen.findAllByText(/Ich gehe vor|Leise|Ich komme mit/)
    expect(said.map((item) => item.textContent)).toEqual(['Ich gehe vor.', 'Leise.', 'Ich komme mit.'])
    const rows = said.map((item) => item.closest('li')!)
    expect(within(rows[0]!).getByText('Mira').closest('span')).not.toHaveClass('sr-only')
    expect(within(rows[1]!).getByText('Mira').closest('span')).toHaveClass('sr-only')
    expect(within(rows[2]!).getByText('Tobin').closest('span')).not.toHaveClass('sr-only')
    expect(screen.getByRole('link', { name: 'Session 4' })).toHaveAttribute('href', `/p/${LOG.id}`)
    expect(screen.getAllByText(/The recording is deleted on Jan 9, 2027/)).toHaveLength(2)
  })

  it('finds lines by word and by who said them', async () => {
    const user = await show(page())
    await user.type(await screen.findByRole('searchbox', { name: 'Search in this transcript' }), 'ICH')
    expect(screen.getByText('2 lines')).toBeInTheDocument()
    expect(screen.queryByText('Leise.')).not.toBeInTheDocument()
    await user.selectOptions(screen.getByLabelText('Who'), 'Tobin')
    expect(screen.getByText('1 line')).toBeInTheDocument()
    await user.type(screen.getByRole('searchbox'), 'x')
    expect(screen.getByText('No line matches.')).toBeInTheDocument()
  })

  it('shows a long session in parts', async () => {
    transcript.lines = Array.from({ length: LINES_AT_ONCE + 5 }, (_, seq) =>
      line('m', seq, seq * 1000, `Satz ${seq}.`),
    )
    const user = await show(page())
    expect(await screen.findByText(`Satz ${LINES_AT_ONCE - 1}.`)).toBeInTheDocument()
    expect(screen.queryByText(`Satz ${LINES_AT_ONCE}.`)).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Show more lines' }))
    expect(screen.getByText(`Satz ${LINES_AT_ONCE + 4}.`)).toBeInTheDocument()
  })

  it('corrects and deletes a line in place, without reading everything again', async () => {
    PUT.mockResolvedValue(ok(undefined, 204))
    DELETE.mockResolvedValue(ok(undefined, 204))
    const user = await show(page())
    await screen.findByText('Leise.')
    const reads = GET.mock.calls.length
    await user.click(screen.getAllByRole('button', { name: 'Correct this line of Mira' })[1]!)
    const field = screen.getByRole('textbox', { name: 'What Mira said' })
    expect(field).toHaveFocus()
    await user.clear(field)
    await user.type(field, ' Ganz leise. ')
    await user.click(screen.getByRole('button', { name: 'Save' }))
    expect(await screen.findByText('Ganz leise.')).toBeInTheDocument()
    expect(screen.getByText('corrected')).toBeInTheDocument()
    expect(PUT.mock.calls[0]?.[1]).toMatchObject({
      params: { path: { id: 't1', recordingId: 'm', seq: 1 } },
      body: { text: 'Ganz leise.' },
    })
    await user.click(screen.getByRole('button', { name: 'Correct this line of Tobin' }))
    await user.click(screen.getByRole('button', { name: 'Delete line' }))
    await waitFor(() => expect(screen.queryByText('Ich komme mit.')).not.toBeInTheDocument())
    expect(GET.mock.calls.length).toBe(reads)
  })

  it('plays a recording from the line that was clicked', async () => {
    const started = vi.spyOn(HTMLMediaElement.prototype, 'play').mockResolvedValue()
    vi.spyOn(HTMLMediaElement.prototype, 'load').mockImplementation(() => undefined)
    const user = await show(page())
    await user.click(await screen.findByRole('button', { name: 'Play Tobin from 0:00:04' }))
    const player = screen.getByLabelText<HTMLAudioElement>('Recording of Tobin')
    expect(player).toHaveAttribute('src', '/api/v1/transcripts/t1/recordings/t/audio')
    expect(started).not.toHaveBeenCalled()
    act(() => void player.dispatchEvent(new Event('loadedmetadata')))
    expect(player.currentTime).toBe(4)
    expect(started).toHaveBeenCalledOnce()
    act(() => void player.dispatchEvent(new Event('error')))
    expect(screen.getByRole('alert')).toHaveTextContent('can’t play')
    vi.restoreAllMocks()
  })

  it('says why a recording failed, and tries again without asking', async () => {
    transcript.status = 'failed'
    transcript.recordings[0] = recording('m', 'Mira', { status: 'failed', problem: 'gpuMemory' })
    transcript.recordings[1] = recording('t', 'Tobin', { status: 'failed', problem: 'gone', hasAudio: false })
    transcript.lines = []
    POST.mockResolvedValue(ok({ ...transcript, status: 'working' }))
    const user = await show(page())
    expect(await screen.findByText(/too little free memory/)).toBeInTheDocument()
    expect(screen.getByText(/lost this recording/)).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Transcribe Tobin again' })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Play Tobin' })).not.toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Transcribe Mira again' }))
    await waitFor(() => expect(POST).toHaveBeenCalledOnce())
  })

  it('asks before text is replaced or a recording deleted', async () => {
    DELETE.mockResolvedValue(fail(503, 'speech_unavailable'))
    const user = await show(page())
    await user.click(await screen.findByRole('button', { name: 'Transcribe Mira again' }))
    expect(screen.getByRole('dialog')).toHaveTextContent('with the corrections you made')
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(POST).not.toHaveBeenCalled()
    await user.click(screen.getByRole('button', { name: 'Delete the recording of Mira' }))
    await user.click(screen.getByRole('button', { name: 'Delete recording' }))
    expect(await screen.findByRole('alert')).toHaveTextContent('isn’t available right now')
  })

  it('tells when there is no such transcript', async () => {
    GET.mockImplementation((path: string) =>
      Promise.resolve(path === '/api/v1/transcripts' ? ok(overview) : fail(404, 'not_found')),
    )
    await show(page())
    expect(await screen.findByRole('alert')).toHaveTextContent('There is no such transcript')
  })
})

/** Just enough of XMLHttpRequest to drive uploads by hand. */
class FakeXhr {
  static all: FakeXhr[] = []
  url = ''
  status = 0
  statusText = ''
  responseText = ''
  body: unknown
  upload: { onprogress: ((event: { loaded: number }) => void) | null } = { onprogress: null }
  onload: (() => void) | null = null
  onerror: (() => void) | null = null
  onabort: (() => void) | null = null
  constructor() {
    FakeXhr.all.push(this)
  }
  open(_method: string, url: string) {
    this.url = url
  }
  setRequestHeader() {}
  send(body: unknown) {
    this.body = body
  }
  abort() {
    this.onabort?.()
  }
  answer(status: number, body: unknown) {
    this.status = status
    this.responseText = JSON.stringify(body)
    this.onload?.()
  }
}

describe('adding recordings', () => {
  beforeEach(() => {
    FakeXhr.all = []
    vi.stubGlobal('XMLHttpRequest', FakeXhr)
    transcript = { ...transcript, status: 'empty', recordings: [], lines: [] }
  })
  const files = (...names: string[]) => names.map((name) => new File(['OggS sound'], name))

  it('sends one file after the other, each with who speaks in it', async () => {
    const user = await show(page())
    await user.upload(await screen.findByLabelText('Choose files'), files('1-mira.ogg', '2-tobin.ogg'))
    const mira = screen.getByRole('textbox', { name: 'Who speaks in 1-mira.ogg' })
    expect(mira).toHaveValue('mira')
    await user.clear(mira)
    expect(screen.getByText('Say who speaks in this file.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Add 2 recordings' })).toBeDisabled()
    await user.type(mira, 'Mira & co')
    await user.click(screen.getByRole('button', { name: 'Add 2 recordings' }))

    expect(FakeXhr.all).toHaveLength(1)
    expect(FakeXhr.all[0]!.url).toBe(
      '/api/v1/transcripts/t1/recordings?speaker=Mira+%26+co&fileName=1-mira.ogg',
    )
    expect(screen.getByText('Stay on this page until the files are uploaded.')).toBeInTheDocument()
    act(() => FakeXhr.all[0]!.upload.onprogress?.({ loaded: 5 }))
    expect(screen.getByRole('progressbar')).toHaveValue(5)
    const added = {
      ...transcript,
      status: 'working',
      recordings: [recording('m', 'Mira & co', { status: 'queued' })],
    }
    act(() => FakeXhr.all[0]!.answer(201, added))
    await waitFor(() => expect(FakeXhr.all).toHaveLength(2))
    expect(screen.getByText('Waiting to be transcribed')).toBeInTheDocument()
    expect(screen.queryByRole('textbox', { name: 'Who speaks in 1-mira.ogg' })).not.toBeInTheDocument()

    // The second one is refused and can be tried again.
    act(() => FakeXhr.all[1]!.answer(422, { error: { code: 'recording_not_audio', message: '' } }))
    expect(await screen.findByRole('alert')).toHaveTextContent('That isn’t a recording')
    await user.click(screen.getByRole('button', { name: 'Try again' }))
    await waitFor(() => expect(FakeXhr.all).toHaveLength(3))
    await user.click(screen.getByRole('button', { name: 'Stop uploading 2-tobin.ogg' }))
    expect(await screen.findByText('Stopped')).toBeInTheDocument()
  })

  it('refuses what can’t be sent before it is', async () => {
    overview.module.maxUploadBytes = 5
    const user = await show(page())
    await user.upload(await screen.findByLabelText('Choose files'), [
      ...files('mira.ogg'),
      new File([], 'tobin.ogg'),
    ])
    expect(screen.getByText(/larger than the 5 byte/)).toBeInTheDocument()
    expect(screen.getByText('This file is empty.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Add 2 recordings' })).toBeDisabled()
    await user.click(screen.getByRole('button', { name: 'Leave out mira.ogg' }))
    await user.click(screen.getByRole('button', { name: 'Leave out tobin.ogg' }))
    await user.upload(
      screen.getByLabelText('Choose files'),
      files(...Array.from({ length: 17 }, (_, n) => `${n}-p${n}.ogg`)),
    )
    expect(screen.getByRole('alert')).toHaveTextContent('at most 16 recordings')
  })

  it('offers nothing while the module doesn’t answer', async () => {
    overview.module.state = 'unavailable'
    await show(page())
    expect(await screen.findByText(/isn’t answering right now/)).toBeInTheDocument()
    expect(screen.queryByText('Add recordings')).not.toBeInTheDocument()
  })
})

describe('the ways to a transcript', () => {
  it('leads from a session log to its transcript, or to a new one', async () => {
    await show(
      <>
        <SessionTranscript pageId={LOG.id} />
        <SessionTranscript pageId="another" />
      </>,
    )
    expect(await screen.findByRole('link', { name: 'Transcript' })).toHaveAttribute(
      'href',
      '/transcripts?t=t1',
    )
    expect(screen.getByRole('link', { name: 'Add recordings' })).toHaveAttribute(
      'href',
      '/transcripts?new=1&page=another',
    )
  })

  it.each([
    ['ready', 0, true],
    ['notInstalled', 1, true],
    ['notInstalled', 0, false],
  ] as const)('is in the sidebar with the module %s and %i transcripts: %s', async (state, count, there) => {
    overview.module.state = state
    overview.transcripts = count ? [transcript] : []
    await show(<TranscriptsNavLink />)
    await waitFor(() => expect(GET).toHaveBeenCalled())
    await act(() => Promise.resolve())
    if (there) expect(await screen.findByRole('link', { name: 'Transcripts' })).toBeInTheDocument()
    else expect(screen.queryByRole('link')).not.toBeInTheDocument()
  })

  it('asks nothing for a player', async () => {
    viewer.scope = scopeFor({ id: 'p1', role: 'player' }, null)
    await show(
      <>
        <TranscriptsNavLink />
        <SessionTranscript pageId={LOG.id} />
      </>,
    )
    expect(GET).not.toHaveBeenCalled()
  })
})
