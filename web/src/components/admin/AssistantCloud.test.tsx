import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { AssistantCard } from './AssistantCard'
import { assistantModule, handSetLocal, SENTINEL_KEY } from './assistantFixtures'

const { GET, PUT, POST, DELETE } = vi.hoisted(() => ({
  GET: vi.fn(),
  PUT: vi.fn(),
  POST: vi.fn(),
  DELETE: vi.fn(),
}))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET, PUT, POST, DELETE },
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))
vi.mock('./AssistantInstaller', () => ({ AssistantInstaller: () => null }))

const CLOUD = '/api/v1/admin/modules/assistant/cloud'
const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const fail = (status: number, code: string) => ({
  error: { error: { code, message: `server text with ${SENTINEL_KEY}` } },
  response: { ok: false, status, statusText: code, headers: new Headers() } as Response,
})

function renderCard() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return render(
    <QueryClientProvider client={client}>
      <AssistantCard />
    </QueryClientProvider>,
  )
}

async function cloudSection() {
  return screen.findByRole('region', { name: 'Cloud model' })
}

/** What the server answers when the key is saved and the cloud model is off. */
const withKey = (extra: Parameters<typeof assistantModule>[0] = {}) =>
  assistantModule({
    enabled: true,
    available: true,
    provider: 'local',
    local: handSetLocal,
    ...extra,
    cloud: { keySet: true, keyHint: 'a605', ...extra.cloud },
  })

/** What the server does: a write answers with the module as it is now, and a read finds it so. */
function answers(method: typeof PUT, module: ReturnType<typeof assistantModule>) {
  method.mockImplementation(() => {
    GET.mockResolvedValue(ok(module))
    return Promise.resolve(ok(module))
  })
}

describe('the cloud model on the Assistant card', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('names who gets the text, in its warning', async () => {
    GET.mockResolvedValue(ok(assistantModule({ local: handSetLocal })))
    renderCard()
    const warning = within(await cloudSection()).getByRole('status')
    for (const word of [/players/i, /DM/, /suggestions/i, /Anthropic/])
      expect(warning).toHaveTextContent(word)
  })

  it('asks for the key in a password field that is not remembered', async () => {
    GET.mockResolvedValue(ok(assistantModule({ local: handSetLocal })))
    renderCard()
    const section = await cloudSection()
    const field = within(section).getByLabelText('API key')
    expect(field).toHaveAttribute('type', 'password')
    expect(field).toHaveAttribute('autocomplete', 'off')
    expect(field).toHaveAttribute('spellcheck', 'false')
    // Nothing to switch on before a key is saved.
    expect(within(section).getByRole('switch', { name: 'Use the Claude API' })).toBeDisabled()
  })

  it('sends the key once, empties the field, and never shows it', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(assistantModule({ local: handSetLocal })))
    answers(PUT, withKey())
    renderCard()
    const section = await cloudSection()
    await user.type(within(section).getByLabelText('API key'), SENTINEL_KEY)
    await user.click(within(section).getByRole('button', { name: 'Save key' }))
    await waitFor(() => expect(PUT).toHaveBeenCalledWith(CLOUD, { body: { key: SENTINEL_KEY } }))
    expect(PUT).toHaveBeenCalledTimes(1)
    expect(await screen.findByText('Key saved, ends in a605.')).toBeInTheDocument()
    expect(screen.queryByLabelText('API key')).not.toBeInTheDocument()
    expect(document.body.innerHTML).not.toContain(SENTINEL_KEY)
    expect(document.body.innerHTML).not.toContain('SENTINEL')
  })

  it('also empties the field when saving the key fails', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(assistantModule({ local: handSetLocal })))
    PUT.mockResolvedValue(fail(422, 'assistant_key_invalid'))
    renderCard()
    const section = await cloudSection()
    await user.type(within(section).getByLabelText('API key'), SENTINEL_KEY)
    await user.click(within(section).getByRole('button', { name: 'Save key' }))
    expect(await screen.findByText(/That isn’t an API key/)).toBeInTheDocument()
    await waitFor(() => expect(within(section).getByLabelText('API key')).toHaveValue(''))
    expect(document.body.innerHTML).not.toContain('SENTINEL')
  })

  it('sends nothing to turn the cloud model on until the box is ticked and the button pressed', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(withKey()))
    answers(PUT, withKey({ provider: 'cloud', cloud: { enabled: true, state: 'on' } }))
    renderCard()
    const section = await cloudSection()
    await user.click(within(section).getByRole('switch', { name: 'Use the Claude API' }))
    const dialog = await screen.findByRole('dialog', { name: 'Send chats to Anthropic?' })
    expect(dialog).toHaveTextContent('The Assistant is on for all players')
    const send = within(dialog).getByRole('button', { name: 'Send chats to Anthropic' })
    expect(send).toBeDisabled()
    expect(PUT).not.toHaveBeenCalled()

    await user.click(
      within(dialog).getByRole('checkbox', { name: /processed by Anthropic outside this server/ }),
    )
    await user.click(send)
    await waitFor(() =>
      expect(PUT).toHaveBeenCalledWith(CLOUD, { body: { enabled: true, acknowledge: true } }),
    )
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(await screen.findByText('Cloud: chats go to Anthropic')).toBeInTheDocument()
  })

  it('leaves the cloud model off when the dialog is cancelled, and asks again from scratch', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(withKey()))
    renderCard()
    const section = await cloudSection()
    const toggle = within(section).getByRole('switch', { name: 'Use the Claude API' })
    await user.click(toggle)
    let dialog = await screen.findByRole('dialog')
    await user.click(within(dialog).getByRole('checkbox'))
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(PUT).not.toHaveBeenCalled()
    expect(toggle).toHaveAttribute('aria-checked', 'false')

    // The box is not still ticked the next time.
    await user.click(toggle)
    dialog = await screen.findByRole('dialog')
    expect(within(dialog).getByRole('checkbox')).not.toBeChecked()
  })

  it('says in the dialog when the Assistant is off for everyone', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(withKey({ enabled: false, available: false })))
    renderCard()
    const section = await cloudSection()
    await user.click(within(section).getByRole('switch', { name: 'Use the Claude API' }))
    expect(await screen.findByRole('dialog')).toHaveTextContent('The Assistant is off. Nobody can chat')
  })

  it('switches the cloud model off with no confirmation', async () => {
    const user = userEvent.setup()
    const on = withKey({ provider: 'cloud', cloud: { enabled: true, state: 'on' } })
    GET.mockResolvedValue(ok(on))
    answers(PUT, withKey())
    renderCard()
    const section = await cloudSection()
    expect(within(section).getByText('Cloud: chats go to Anthropic')).toBeInTheDocument()
    await user.click(within(section).getByRole('switch', { name: 'Use the Claude API' }))
    await waitFor(() => expect(PUT).toHaveBeenCalledWith(CLOUD, { body: { enabled: false } }))
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument()
  })

  it('needs the same consent to replace the key while the cloud model is on', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(withKey({ provider: 'cloud', cloud: { enabled: true, state: 'on' } })))
    answers(PUT, withKey({ provider: 'cloud', cloud: { enabled: true, state: 'on', keyHint: 'beef' } }))
    renderCard()
    const section = await cloudSection()
    await user.click(within(section).getByRole('button', { name: 'Replace key' }))
    await user.type(within(section).getByLabelText('API key'), SENTINEL_KEY)
    await user.click(within(section).getByRole('button', { name: 'Save key' }))
    const dialog = await screen.findByRole('dialog', { name: 'Replace the key while the cloud model is on?' })
    expect(PUT).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole('checkbox'))
    await user.click(within(dialog).getByRole('button', { name: 'Replace the key' }))
    await waitFor(() =>
      expect(PUT).toHaveBeenCalledWith(CLOUD, { body: { key: SENTINEL_KEY, acknowledge: true } }),
    )
    expect(await screen.findByText('Key saved, ends in beef.')).toBeInTheDocument()
    expect(document.body.innerHTML).not.toContain('SENTINEL')
  })

  it('closes the consent dialog when a key replacement fails, and never sends an empty key', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(withKey({ provider: 'cloud', cloud: { enabled: true, state: 'on' } })))
    PUT.mockResolvedValue(fail(422, 'assistant_key_invalid'))
    renderCard()
    const section = await cloudSection()
    await user.click(within(section).getByRole('button', { name: 'Replace key' }))
    await user.type(within(section).getByLabelText('API key'), SENTINEL_KEY)
    await user.click(within(section).getByRole('button', { name: 'Save key' }))
    const dialog = await screen.findByRole('dialog', { name: 'Replace the key while the cloud model is on?' })
    await user.click(within(dialog).getByRole('checkbox'))
    await user.click(within(dialog).getByRole('button', { name: 'Replace the key' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(within(section).getByRole('alert')).toBeInTheDocument()
    expect(PUT).toHaveBeenCalledTimes(1)
    expect(PUT).toHaveBeenCalledWith(CLOUD, { body: { key: SENTINEL_KEY, acknowledge: true } })
    expect(screen.queryByDisplayValue(SENTINEL_KEY)).not.toBeInTheDocument()
  })

  it('needs its own consent to send rulebook text, and none to stop', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(withKey()))
    answers(PUT, withKey({ cloud: { includeSourcebooks: true } }))
    renderCard()
    const section = await cloudSection()
    const box = within(section).getByRole('checkbox', {
      name: 'Also send rulebook text from Sourcebooks to Anthropic',
    })
    await user.click(box)
    const dialog = await screen.findByRole('dialog', { name: 'Send rulebook text to Anthropic?' })
    expect(PUT).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole('checkbox', { name: /rulebook text from Sourcebooks is sent/ }))
    await user.click(within(dialog).getByRole('button', { name: 'Send rulebook text' }))
    await waitFor(() =>
      expect(PUT).toHaveBeenCalledWith(CLOUD, { body: { includeSourcebooks: true, acknowledge: true } }),
    )
    await waitFor(() => expect(box).toBeChecked())

    answers(PUT, withKey())
    await user.click(box)
    await waitFor(() => expect(PUT).toHaveBeenLastCalledWith(CLOUD, { body: { includeSourcebooks: false } }))
  })

  it('saves the model and the daily limit', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(withKey()))
    answers(PUT, withKey({ cloud: { model: 'claude-sonnet-5-5', dailyTokenCeiling: 500_000 } }))
    renderCard()
    const section = await cloudSection()
    expect(within(section).getByLabelText('Model')).toHaveValue('claude-opus-5-5')
    const save = within(section).getByRole('button', { name: 'Save settings' })
    expect(save).toBeDisabled()
    await user.clear(within(section).getByLabelText('Model'))
    await user.type(within(section).getByLabelText('Model'), 'claude-sonnet-5-5')
    await user.clear(within(section).getByLabelText('Daily token limit'))
    await user.type(within(section).getByLabelText('Daily token limit'), '500000')
    await user.click(save)
    await waitFor(() =>
      expect(PUT).toHaveBeenCalledWith(CLOUD, {
        body: { model: 'claude-sonnet-5-5', dailyTokenCeiling: 500_000 },
      }),
    )
    expect(await within(section).findByText('Settings saved.')).toBeInTheDocument()
  })

  it('offers the known models as suggestions', async () => {
    GET.mockResolvedValue(ok(withKey()))
    renderCard()
    const section = await cloudSection()
    const list = within(section).getByLabelText('Model').getAttribute('list')
    const options = [...document.querySelectorAll(`datalist#${CSS.escape(list ?? '')} option`)].map((o) =>
      o.getAttribute('value'),
    )
    expect(options).toEqual(['claude-opus-5-5', 'claude-sonnet-5-5', 'claude-haiku-5-5'])
  })

  it('removes the key after a confirmation', async () => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(withKey({ provider: 'cloud', cloud: { enabled: true, state: 'on' } })))
    answers(DELETE, assistantModule({ local: handSetLocal }))
    renderCard()
    const section = await cloudSection()
    await user.click(within(section).getByRole('button', { name: 'Remove key' }))
    const dialog = await screen.findByRole('dialog', { name: 'Remove the API key?' })
    expect(DELETE).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole('button', { name: 'Remove key' }))
    await waitFor(() => expect(DELETE).toHaveBeenCalledWith(`${CLOUD}/key`))
    expect(await within(section).findByText('No key saved yet.')).toBeInTheDocument()
  })

  it.each([
    [{ ok: true, state: 'on' }, 'Anthropic accepts the key and the model.'],
    [{ ok: false, state: 'keyRejected' }, 'Anthropic did not accept the key. Replace it.'],
    [{ ok: false, state: 'modelNotFound' }, 'Anthropic does not know this model. Check the model id.'],
    [{ ok: false, state: 'rateLimited' }, 'Anthropic is limiting requests right now. Try again later.'],
    [{ ok: false, state: 'off' }, 'Anthropic could not be reached from this server.'],
  ] as const)('shows a fixed sentence for a key test that found %o', async (result, sentence) => {
    const user = userEvent.setup()
    GET.mockResolvedValue(ok(withKey()))
    // A message from upstream must never reach the page.
    POST.mockResolvedValue(ok({ ...result, message: `upstream says ${SENTINEL_KEY}` }))
    renderCard()
    const section = await cloudSection()
    await user.click(within(section).getByRole('button', { name: 'Test key' }))
    expect(await within(section).findByText(sentence)).toBeInTheDocument()
    expect(POST).toHaveBeenCalledWith(`${CLOUD}/test`)
    expect(document.body.innerHTML).not.toContain('upstream says')
  })

  it('shows nothing of the cloud model but a note when the host turned it off', async () => {
    GET.mockResolvedValue(ok(assistantModule({ local: handSetLocal, cloud: { allowed: false } })))
    renderCard()
    const section = await screen.findByRole('region', { name: 'Cloud model' })
    expect(within(section).getByText(/The host turned the cloud model off/)).toBeInTheDocument()
    expect(within(section).queryByRole('switch')).not.toBeInTheDocument()
    expect(within(section).queryByLabelText('API key')).not.toBeInTheDocument()
  })

  it('says why the cloud model does not answer', async () => {
    GET.mockResolvedValue(ok(withKey({ cloud: { state: 'keyRejected' } })))
    renderCard()
    const section = await cloudSection()
    expect(within(section).getByRole('alert')).toHaveTextContent('Anthropic rejected the key. Replace it.')
  })

  it('notes that a model on the server is set up but not used while the cloud is on', async () => {
    GET.mockResolvedValue(
      ok(withKey({ enabled: false, provider: 'cloud', cloud: { enabled: true, state: 'on' } })),
    )
    renderCard()
    const section = await cloudSection()
    expect(within(section).getByText(/set up but not used while the cloud model is on/)).toBeInTheDocument()
    expect(
      within(section).getByText('The Assistant is off. Turn it on to use the cloud model.'),
    ).toBeInTheDocument()
  })
})
