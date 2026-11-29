import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { act, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { Editor } from '@tiptap/core'
import { type RefObject, createRef, useImperativeHandle, useState } from 'react'
import { beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'

import type { AssetView } from '@/api/assets'
import type { Audience, PageView } from '@/api/content'
import type { RelationView } from '@/api/relations'
import { ALL_PLAYERS, DM_ONLY } from '@/lib/audience'

import { kindMeta, type PageKind } from './meta'
import type { SheetData } from './sheet'
import { SheetEditor } from './SheetEditor'

const relationsApi = vi.hoisted(() => ({ deleteRelation: vi.fn(), createRelation: vi.fn() }))
vi.mock('@/api/relations', async (original) => ({
  ...(await original<typeof import('@/api/relations')>()),
  ...relationsApi,
}))
const uploadAsset = vi.hoisted(() => vi.fn<(file: File) => Promise<AssetView>>())
vi.mock('@/api/assets', async (original) => ({
  ...(await original<typeof import('@/api/assets')>()),
  uploadAsset,
}))

const env = {
  players: [],
  names: new Map<string, string>(),
  pageEffective: undefined,
  mentionStatus: new Map(),
}

function renderEditor(kind: PageKind, initial: SheetData = {}, pageEffective: Audience = ALL_PLAYERS) {
  const saved: SheetData[] = []
  function Harness() {
    const [sheet, setSheet] = useState(initial)
    return (
      <SheetEditor
        kind={kind}
        sheet={sheet}
        onChange={(next) => {
          saved.push(next)
          setSheet(next)
        }}
        pageEffective={pageEffective}
        players={[]}
        names={new Map()}
        env={env}
        onQuickCreate={() => Promise.reject(new Error('not in this test'))}
        livePage={undefined}
      />
    )
  }
  render(
    <QueryClientProvider client={new QueryClient()}>
      <Harness />
    </QueryClientProvider>,
  )
  return saved
}

type SaveError = { field: string; message: string } | undefined

/** What a test changes from outside, as the page editor would: the save error and the live page. */
interface Controls {
  setError: (error: SaveError) => void
  setLivePage: (page: PageView | undefined) => void
}

/** The editor in a router (relation values link to their pages), with a DM signed in. */
async function renderLive(
  kind: PageKind,
  livePage: PageView | undefined,
  initial: SheetData = {},
  cached: [readonly unknown[], unknown][] = [],
) {
  const controls: RefObject<Controls | null> = createRef()
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  for (const [key, data] of cached) client.setQueryData(key, data)
  function Harness() {
    const [sheet, setSheet] = useState(initial)
    const [error, setError] = useState<SaveError>(undefined)
    const [live, setLive] = useState(livePage)
    useImperativeHandle(controls, () => ({ setError, setLivePage: setLive }), [])
    return (
      <SheetEditor
        kind={kind}
        sheet={sheet}
        onChange={setSheet}
        pageEffective={ALL_PLAYERS}
        players={[]}
        names={new Map()}
        env={env}
        onQuickCreate={() => Promise.reject(new Error('not in this test'))}
        livePage={live}
        error={error}
      />
    )
  }
  const router = createRouter({
    routeTree: createRootRoute({ component: Harness }),
    history: createMemoryHistory(),
  })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  await screen.findByRole('tablist')
  return { controls: () => controls.current as Controls, client }
}

/** A relation field's label, which takes focus when the control that had it goes away. */
function fieldLabel(name: string) {
  return screen.getByText(name, { selector: 'span[tabindex="-1"]' })
}

function character(relations: RelationView[] = []): PageView {
  return {
    id: 'p',
    universe: { id: 'u', name: 'U' },
    kind: 'character',
    title: 'Hero',
    slug: 'hero',
    relations,
    dm: { effectiveAudience: ALL_PLAYERS } as PageView['dm'],
  }
}

function bornIn(id: string, title: string): RelationView {
  return {
    id,
    kind: 'bornIn',
    direction: 'outgoing',
    other: { id: `page-${id}`, title, slug: id, kind: 'site' },
    dm: {
      version: 1,
      audience: DM_ONLY,
      effectiveAudience: DM_ONLY,
      containerAudience: ALL_PLAYERS,
      sourcePageId: 'p',
      targetPageId: `page-${id}`,
    },
  }
}

beforeAll(() => {
  // jsdom has no layout, and ProseMirror measures text to scroll the selection into view.
  Range.prototype.getClientRects = () => [] as unknown as DOMRectList
  Range.prototype.getBoundingClientRect = () => DOMRect.fromRect()
})

describe('SheetEditor', () => {
  beforeEach(() => {
    relationsApi.deleteRelation.mockReset()
    relationsApi.createRelation.mockReset()
    uploadAsset.mockReset()
  })

  it('shows one tab per section group, with only the open one mounted', async () => {
    const user = userEvent.setup()
    renderEditor('character')
    const tabs = within(screen.getByRole('tablist')).getAllByRole('tab')
    const labels = tabs.map((tab) => tab.textContent)
    // One tab per group in metadata order: quick facts first, the DM group last.
    expect(labels).toHaveLength(kindMeta('character').groups.length)
    expect(labels[0]).toBe('Quick facts')
    expect(labels).toContain('Divine')
    expect(labels.at(-1)).toBe('DM')
    expect(tabs[0]).toHaveAttribute('aria-selected', 'true')
    expect(screen.getAllByRole('tabpanel')).toHaveLength(1)

    await user.click(screen.getByRole('tab', { name: 'DM' }))
    const panel = screen.getByRole('tabpanel')
    expect(within(panel).getByText('Only DMs ever see this section.')).toBeInTheDocument()
    // The DM group has no audience controls: it is DM-only, always (INV-6).
    expect(within(panel).queryByRole('button', { name: /who can see/i })).not.toBeInTheDocument()
  })

  it('moves between tabs with the arrow keys, Home and End, with one tab in the Tab order', async () => {
    const user = userEvent.setup()
    renderEditor('character')
    const tab = (name: string) => screen.getByRole('tab', { name })
    expect(tab('Quick facts')).toHaveAttribute('tabindex', '0')
    expect(tab('Names')).toHaveAttribute('tabindex', '-1')
    // Only the open tab points at its panel; the others aren't rendered.
    expect(tab('Names')).not.toHaveAttribute('aria-controls')
    expect(tab('Quick facts')).toHaveAttribute('aria-controls', screen.getByRole('tabpanel').id)

    await user.click(tab('Quick facts'))
    await user.keyboard('{ArrowRight}')
    expect(tab('Names')).toHaveFocus()
    expect(tab('Names')).toHaveAttribute('aria-selected', 'true')
    expect(tab('Names')).toHaveAttribute('tabindex', '0')
    expect(tab('Quick facts')).toHaveAttribute('tabindex', '-1')

    await user.keyboard('{End}')
    expect(tab('DM')).toHaveFocus()
    expect(tab('DM')).toHaveAttribute('aria-selected', 'true')
    await user.keyboard('{ArrowRight}')
    expect(tab('Quick facts')).toHaveFocus()
    await user.keyboard('{ArrowLeft}')
    expect(tab('DM')).toHaveFocus()
    await user.keyboard('{Home}')
    expect(tab('Quick facts')).toHaveFocus()
    expect(tab('Quick facts')).toHaveAttribute('aria-selected', 'true')
  })

  it('opens the tab of a new save error once, not again for the same error', async () => {
    const user = userEvent.setup()
    const { controls } = await renderLive('character', undefined)
    const error = { field: 'sheet.quickFacts.dateOfBirth', message: 'The date is not valid.' }
    await user.click(screen.getByRole('tab', { name: 'Appearance' }))
    act(() => controls().setError({ ...error }))
    expect(screen.getByRole('tab', { name: 'Quick facts' })).toHaveAttribute('aria-selected', 'true')
    expect(screen.getByRole('alert')).toHaveTextContent('The date is not valid.')

    // The DM moves on while the error stands; the page editor re-renders with an equal error.
    await user.click(screen.getByRole('tab', { name: 'Appearance' }))
    act(() => controls().setError({ ...error }))
    expect(screen.getByRole('tab', { name: 'Appearance' })).toHaveAttribute('aria-selected', 'true')

    // A different error opens its tab again.
    act(() => controls().setError({ field: 'sheet.naming.givenName', message: 'Too long.' }))
    expect(screen.getByRole('tab', { name: 'Names' })).toHaveAttribute('aria-selected', 'true')
  })

  it('explains that Divine stays hidden from players until the character is a deity', async () => {
    const user = userEvent.setup()
    renderEditor('character')
    await user.click(screen.getByRole('tab', { name: 'Divine' }))
    expect(screen.getByText(/players see this only while type is “deity”/i)).toBeInTheDocument()

    await user.click(screen.getByRole('tab', { name: 'Quick facts' }))
    await user.selectOptions(screen.getByRole('combobox', { name: 'Type' }), 'Deity')
    await user.click(screen.getByRole('tab', { name: 'Divine' }))
    expect(screen.queryByText(/players see this only while/i)).not.toBeInTheDocument()
  })

  it('explains a met condition that the deciding field still narrows (a secret god)', async () => {
    const user = userEvent.setup()
    renderEditor('character', {
      quickFacts: { characterType: { value: { key: 'deity' }, audience: DM_ONLY } },
    })
    await user.click(screen.getByRole('tab', { name: 'Divine' }))
    const panel = screen.getByRole('tabpanel')
    expect(within(panel).getByText('Players see this only if they can see Type.')).toBeInTheDocument()
    // The section's own control can't help: it is narrowed to DM only, and says so.
    expect(
      within(panel).getByRole('button', {
        name: 'Who can see Divine: Everyone who can see the page. Effectively: DM only',
      }),
    ).toBeVisible()

    await user.click(screen.getByRole('tab', { name: 'Quick facts' }))
    await user.click(screen.getByRole('button', { name: /^Who can see Type/ }))
    await user.click(screen.getByLabelText('Everyone who can see the section'))
    await user.keyboard('{Escape}')
    await user.click(screen.getByRole('tab', { name: 'Divine' }))
    expect(screen.queryByText('Players see this only if they can see Type.')).not.toBeInTheDocument()
  })

  it('writes field values into their group; fields inherit the section audience by default', async () => {
    const user = userEvent.setup()
    const saved = renderEditor('character')
    await user.selectOptions(screen.getByRole('combobox', { name: 'Status' }), 'Missing')
    expect(saved.at(-1)).toEqual({ quickFacts: { status: { value: { key: 'missing' } } } })
    expect(
      screen.getByRole('button', { name: 'Who can see Status: Everyone who can see the section' }),
    ).toBeVisible()
  })

  it('names the effective audience on a narrowed audience button', () => {
    renderEditor('character', { quickFacts: { audience: DM_ONLY } })
    expect(
      screen.getByRole('button', {
        name: 'Who can see Status: Everyone who can see the section. Effectively: DM only',
      }),
    ).toBeVisible()
  })

  it('explains a closed field condition next to the field (a player character’s account)', async () => {
    const user = userEvent.setup()
    renderEditor('character')
    expect(screen.getByText(/players see this only while type is “player character”/i)).toBeInTheDocument()
    await user.selectOptions(screen.getByRole('combobox', { name: 'Type' }), 'Player character')
    expect(
      screen.queryByText(/players see this only while type is “player character”/i),
    ).not.toBeInTheDocument()
  })

  it('offers no "same as section" for fields that default to DM only (ADR-076)', async () => {
    const user = userEvent.setup()
    renderEditor('sessionLog')
    await user.click(screen.getByRole('tab', { name: 'What happened' }))
    expect(screen.getByRole('button', { name: 'Who can see Open threads: DM only' })).toBeVisible()
  })

  it('names each relation field’s Add button and date part after its field', async () => {
    await renderLive('character', character())
    expect(screen.getByRole('button', { name: 'Add relationship: Species' })).toBeVisible()
    expect(screen.getByRole('button', { name: 'Add relationship: Place of birth' })).toBeVisible()
    expect(screen.getByRole('spinbutton', { name: 'Date of birth Year' })).toHaveAttribute(
      'min',
      '-1000000000',
    )
    expect(screen.getByRole('spinbutton', { name: 'Date of death Month' })).toHaveAttribute('max', '99')
    expect(screen.getByRole('group', { name: 'Date of birth' })).toBeInTheDocument()
  })

  it('asks before removing a relation, and keeps focus in the field', async () => {
    const user = userEvent.setup()
    relationsApi.deleteRelation.mockResolvedValue(undefined)
    await renderLive('character', character([bornIn('r1', 'Waterdeep')]))
    const remove = screen.getByRole('button', { name: 'Remove the relation to Waterdeep' })

    await user.click(remove)
    const dialog = await screen.findByRole('dialog', { name: 'Delete “born in Waterdeep”?' })
    expect(relationsApi.deleteRelation).not.toHaveBeenCalled()
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }))
    await waitFor(() => expect(remove).toHaveFocus())
    expect(relationsApi.deleteRelation).not.toHaveBeenCalled()

    await user.click(remove)
    await user.click(within(await screen.findByRole('dialog')).getByRole('button', { name: 'Delete' }))
    expect(relationsApi.deleteRelation).toHaveBeenCalledWith('r1')
    // The row goes away with the refetch; focus waits on the field's label.
    await waitFor(() => expect(fieldLabel('Place of birth')).toHaveFocus())
  })

  it('keeps a tab mounted while its prompts upload images, so they still go into the prompt', async () => {
    const user = userEvent.setup()
    const face = '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0f'
    let finish: (asset: AssetView) => void = () => undefined
    uploadAsset.mockReturnValue(new Promise((resolve) => (finish = resolve)))
    const saved = renderEditor('character')
    await user.click(screen.getByRole('tab', { name: 'Appearance' }))
    const surface = screen.getByRole('textbox', { name: 'General physical condition' })
    // TipTap hangs the editor on its element.
    const editor: unknown = Reflect.get(surface, 'editor')
    if (!(editor instanceof Editor)) throw new Error('the editor is not mounted')
    const file = new File(['png'], 'scar.png', { type: 'image/png' })
    const paste = {
      clipboardData: { files: [file], getData: () => '' },
    } as unknown as ClipboardEvent
    act(() => void editor.view.pasteHTML('', paste))

    // The DM moves on while it uploads: the tab stays, hidden, for the image to go in.
    await user.click(screen.getByRole('tab', { name: 'Names' }))
    expect(screen.getAllByRole('tabpanel')).toHaveLength(1)
    expect(screen.getAllByRole('tabpanel', { hidden: true })).toHaveLength(2)
    expect(surface).toBeInTheDocument()

    await act(async () => {
      finish({ id: face, filename: 'scar.png', format: 'png', width: 1, height: 1, createdAt: '' })
      await Promise.resolve()
    })
    expect(JSON.stringify(saved.at(-1)?.appearance)).toContain(face)
    // Once it's in, the tab goes as any closed tab does.
    await waitFor(() => expect(screen.getAllByRole('tabpanel', { hidden: true })).toHaveLength(1))
    expect(surface).not.toBeInTheDocument()
  })

  it('names a listed map of another universe from the live page', async () => {
    const region: PageView = {
      id: 'r',
      universe: { id: 'u', name: 'U' },
      kind: 'region',
      title: 'The Vale',
      slug: 'the-vale',
      maps: [{ id: 'm-far', title: 'Far isles' }],
      dm: { effectiveAudience: ALL_PLAYERS } as PageView['dm'],
    }
    // The universe's maps don't include it, but the live page names it.
    await renderLive('region', region, { quickFacts: { mainMap: { value: ['m-far'] } } }, [
      [['v', 'dm', 'maps', 'u'], [{ id: 'm1', title: 'Map of the Vale' }]],
      [['v', 'dm', 'map', 'm-far'], { id: 'm-far', title: 'Far isles' }],
    ])
    const list = await screen.findByRole('list', { name: 'Maps' })
    expect(within(list).getByRole('listitem')).toHaveTextContent('Far isles')
    expect(screen.getByRole('button', { name: 'Remove Far isles' })).toBeInTheDocument()
    expect(screen.queryByText('Map unavailable')).not.toBeInTheDocument()
  })

  it('moves focus to the field’s label when an added relation fills it', async () => {
    const user = userEvent.setup()
    const site = { id: 's1', title: 'Waterdeep', slug: 'waterdeep', kind: 'site' as const }
    const { controls, client } = await renderLive('character', character())
    client.setQueryData(['v', 'dm', 'search', 'Wat', null], [{ ...site, universeId: 'u' }])
    client.setQueryData(['v', 'dm', 'page', 's1'], {
      ...site,
      universe: { id: 'u', name: 'U' },
      dm: { effectiveAudience: ALL_PLAYERS },
    })
    relationsApi.createRelation.mockResolvedValue(bornIn('r1', 'Waterdeep'))

    await user.click(screen.getByRole('button', { name: 'Add relationship: Place of birth' }))
    const dialog = await screen.findByRole('dialog', { name: 'Add a relationship' })
    await user.click(within(dialog).getByLabelText('Other page'))
    await user.paste('Wat')
    await user.click(await within(dialog).findByRole('button', { name: /^Waterdeep/ }))
    await user.click(within(dialog).getByRole('button', { name: 'Add relationship' }))
    await waitFor(() => expect(dialog).not.toBeInTheDocument())
    expect(relationsApi.createRelation).toHaveBeenCalledWith(
      expect.objectContaining({ sourcePageId: 'p', targetPageId: 's1', kind: 'bornIn' }),
    )

    // The refetched page has the relation: place of birth is full, and its Add button goes away.
    act(() => controls().setLivePage(character([bornIn('r1', 'Waterdeep')])))
    expect(screen.queryByRole('button', { name: 'Add relationship: Place of birth' })).not.toBeInTheDocument()
    await waitFor(() => expect(fieldLabel('Place of birth')).toHaveFocus())
  })
})
