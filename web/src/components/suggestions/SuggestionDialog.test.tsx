import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { PageView } from '@/api/content'
import type { User } from '@/api/users'

import { SuggestionDialog } from './SuggestionDialog'

const { POST } = vi.hoisted(() => ({ POST: vi.fn() }))
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { POST },
}))

const ok = (data: unknown) => ({ data, response: { ok: true, status: 200 } as Response })
const PAGE_ID = '0190c0de-0000-7000-8000-000000000001'
const MIRA = '0190c0de-0000-7000-8000-0000000000aa'
const TOBIN = '0190c0de-0000-7000-8000-0000000000bb'
const GONE = '0190c0de-0000-7000-8000-0000000000cc'
const page = { id: PAGE_ID, title: 'The Sunken Temple' } as PageView
const player = (id: string, displayName: string, active = true) =>
  ({ id, displayName, username: displayName.toLowerCase(), role: 'player', active }) as User
const players = [player(MIRA, 'Mira'), player(TOBIN, 'Tobin'), player(GONE, 'Gone', false)]
const scope = { key: 'dm', headers: {}, isDm: true, viewingAs: null }

const CHECKS = {
  checks: [
    {
      skill: 'arcana',
      why: 'She reads the sigils.',
      steps: [
        { dc: 10, learns: 'The sigils are old.' },
        { dc: 15, learns: 'They bind something.' },
      ],
    },
    { skill: 'history', why: '', steps: [{ dc: 20, learns: 'A cult built it.' }] },
  ],
  playerCanSeePage: true,
}

function renderDialog(props: Partial<Parameters<typeof SuggestionDialog>[0]> = {}) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  const onClose = vi.fn()
  const onRevealed = vi.fn()
  render(
    <QueryClientProvider client={client}>
      <SuggestionDialog
        page={page}
        scope={scope}
        start={{ text: 'The cult built it to bind a demon.', blockIndex: 2 }}
        mode="checks"
        players={players}
        onClose={onClose}
        onRevealed={onRevealed}
        {...props}
      />
    </QueryClientProvider>,
  )
  return { client, onClose, onRevealed }
}

describe('SuggestionDialog', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('asks for checks with the passage, the player and the approach, and lists them', async () => {
    const user = userEvent.setup()
    POST.mockResolvedValue(ok(CHECKS))
    renderDialog()
    const dialog = screen.getByRole('dialog', { name: 'Suggest skill and DC' })
    expect(within(dialog).getByLabelText(/What the player wants to know/)).toHaveValue(
      'The cult built it to bind a demon.',
    )
    // Only active players can be chosen.
    const select = within(dialog).getByRole('combobox', { name: 'Player' })
    expect(
      within(select)
        .getAllByRole('option')
        .map((option) => option.textContent),
    ).toEqual(['Mira', 'Tobin'])
    await user.selectOptions(select, 'Tobin')
    await user.type(within(dialog).getByLabelText(/How does the player try/), 'She studies the carvings.')
    await user.click(within(dialog).getByRole('button', { name: 'Suggest' }))

    await waitFor(() => expect(POST).toHaveBeenCalledTimes(1))
    const [path, init] = POST.mock.calls[0] as [string, { body: unknown; signal: AbortSignal }]
    expect(path).toBe('/api/v1/suggestions/checks')
    expect(init.body).toEqual({
      pageId: PAGE_ID,
      playerId: TOBIN,
      selection: 'The cult built it to bind a demon.',
      approach: 'She studies the carvings.',
      language: 'en',
    })
    expect(init.signal).toBeInstanceOf(AbortSignal)

    const results = await within(dialog).findByRole('region', { name: 'Suggested checks' })
    expect(within(results).getByText('Arcana')).toBeInTheDocument()
    expect(within(results).getByText('DC 10')).toBeInTheDocument()
    expect(within(results).getByText('They bind something.')).toBeInTheDocument()
    expect(within(results).getByText('History')).toBeInTheDocument()
  })

  it('goes from a suggested check to the roll, and reveals the edited text', async () => {
    const user = userEvent.setup()
    POST.mockImplementation((path: string) =>
      Promise.resolve(
        path === '/api/v1/suggestions/checks'
          ? ok(CHECKS)
          : path === '/api/v1/suggestions/knowledge'
            ? ok({ text: 'You recall the sigils.', note: '17 beats 15.', playerCanSeePage: true })
            : ok({ id: PAGE_ID }),
      ),
    )
    const { onRevealed } = renderDialog()
    const dialog = screen.getByRole('dialog')
    await user.click(within(dialog).getByRole('button', { name: 'Suggest' }))
    await user.click(await within(dialog).findByRole('button', { name: 'Enter the roll for Arcana' }))

    expect(within(dialog).getByRole('radio', { name: 'After the roll' })).toBeChecked()
    expect(within(dialog).getByRole('combobox', { name: 'Skill rolled' })).toHaveValue('arcana')
    const roll = within(dialog).getByRole('spinbutton', { name: 'Roll total' })
    await waitFor(() => expect(roll).toHaveFocus())
    const ask = within(dialog).getByRole('button', { name: 'Suggest' })
    expect(ask).toBeDisabled()
    await user.type(roll, '17')
    await user.click(ask)

    await waitFor(() =>
      expect(POST).toHaveBeenCalledWith(
        '/api/v1/suggestions/knowledge',
        expect.objectContaining({
          body: expect.objectContaining({
            skill: 'arcana',
            roll: 17,
            playerId: MIRA,
            // The steps the DM was shown for Arcana decide what 17 earns.
            steps: CHECKS.checks[0]?.steps,
          }) as unknown,
        }),
      ),
    )
    const result = await within(dialog).findByRole('region', { name: 'What Mira learns' })
    const text = within(result).getByRole('textbox', { name: 'What Mira learns' })
    expect(text).toHaveValue('You recall the sigils.')
    expect(within(result).getByText('Why this much: 17 beats 15.')).toBeInTheDocument()
    const label = within(result).getByRole('textbox', { name: /Label/ })
    expect(label).toHaveValue('Arcana check: 17')

    await user.clear(text)
    await user.type(text, 'You recall the sigils bind a demon.')
    await user.click(within(result).getByRole('button', { name: 'Reveal to Mira' }))
    await waitFor(() =>
      expect(POST).toHaveBeenCalledWith('/api/v1/suggestions/reveal', {
        body: {
          pageId: PAGE_ID,
          playerId: MIRA,
          text: 'You recall the sigils bind a demon.',
          label: 'Arcana check: 17',
          selection: 'The cult built it to bind a demon.',
          blockIndex: 2,
        },
      }),
    )
    await waitFor(() => expect(onRevealed).toHaveBeenCalledWith('Mira'))
  })

  it('sends no steps for another skill, or once the passage changed', async () => {
    const user = userEvent.setup()
    POST.mockImplementation((path: string) =>
      Promise.resolve(
        path === '/api/v1/suggestions/checks'
          ? ok(CHECKS)
          : ok({ text: 'You recall little.', playerCanSeePage: true }),
      ),
    )
    renderDialog()
    const dialog = screen.getByRole('dialog')
    await user.click(within(dialog).getByRole('button', { name: 'Suggest' }))
    await user.click(await within(dialog).findByRole('button', { name: 'Enter the roll for Arcana' }))
    await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Skill rolled' }), 'nature')
    await user.type(within(dialog).getByRole('spinbutton', { name: 'Roll total' }), '12')
    await user.click(within(dialog).getByRole('button', { name: 'Suggest' }))
    await waitFor(() => expect(POST).toHaveBeenCalledTimes(2))
    const bodyOf = (call: number) =>
      (POST.mock.calls[call] as [string, { body: Record<string, unknown> }])[1].body
    expect(bodyOf(1)).not.toHaveProperty('steps')

    await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Skill rolled' }), 'arcana')
    await user.type(within(dialog).getByLabelText(/What the player wants to know/), ' Also the door.')
    await user.click(within(dialog).getByRole('button', { name: /Suggest/ }))
    await waitFor(() => expect(POST).toHaveBeenCalledTimes(3))
    expect(bodyOf(2)).toMatchObject({ skill: 'arcana' })
    expect(bodyOf(2)).not.toHaveProperty('steps')
  })

  it('says when the player cannot see the page, and does not offer the reveal', async () => {
    const user = userEvent.setup()
    POST.mockResolvedValue(ok({ text: 'You find gold.', playerCanSeePage: false }))
    renderDialog({ mode: 'knowledge' })
    const dialog = screen.getByRole('dialog', { name: 'Suggest knowledge after roll' })
    await user.type(within(dialog).getByRole('spinbutton', { name: 'Roll total' }), '12')
    await user.click(within(dialog).getByRole('button', { name: 'Suggest' }))
    expect(await within(dialog).findByText(/Mira can’t see this page yet/)).toBeInTheDocument()
    expect(within(dialog).getByRole('button', { name: 'Reveal to Mira' })).toBeDisabled()
  })

  it('shows the server’s error in words', async () => {
    const user = userEvent.setup()
    POST.mockResolvedValue({
      error: { error: { code: 'suggestion_failed', message: 'x' } },
      response: { ok: false, status: 502, headers: new Headers() } as Response,
    })
    renderDialog()
    await user.click(screen.getByRole('button', { name: 'Suggest' }))
    expect(await screen.findByRole('alert')).toHaveTextContent(
      'The model couldn’t make a suggestion. Try again.',
    )
  })
})
