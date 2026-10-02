import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { JSONContent } from '@tiptap/core'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError } from '@/api/client'
import type { Audience } from '@/api/content'
import { mapKeys, type MapView, type PinView } from '@/api/maps'

import { PinPanel, type PinPanelProps } from './PinPanel'
import { ALL, dmScope, names, players, testFloor, testGroup, testMap, testPin } from './testing'
import { useMapWrites } from './writes'

const updatePin = vi.hoisted(() => vi.fn())
const deletePin = vi.hoisted(() => vi.fn())
vi.mock('@/api/maps', async (original) => ({
  ...(await original<typeof import('@/api/maps')>()),
  updatePin,
  deletePin,
}))
// TipTap needs a real layout engine; the stand-in hands the test the editor's change callback.
const description = vi.hoisted(() => {
  const standIn: { onChange: (doc: JSONContent) => void; toolbarClassName: string | undefined } = {
    onChange: () => undefined,
    toolbarClassName: undefined,
  }
  return standIn
})
vi.mock('@/editor/RichTextEditor', async () => {
  const { useLayoutEffect } = await import('react')
  return {
    RichTextEditor: ({
      onChange,
      toolbarClassName,
    }: {
      onChange: (doc: JSONContent) => void
      toolbarClassName?: string
    }) => {
      useLayoutEffect(() => {
        description.onChange = onChange
        description.toolbarClassName = toolbarClassName
      })
      return null
    },
  }
})

const mira: Audience = { kind: 'players', players: ['mira'] }

function Harness(props: Omit<PinPanelProps, 'write' | 'scope' | 'players' | 'names'>) {
  const { write, state } = useMapWrites(dmScope)
  return (
    <>
      <p data-testid="status">{state.kind === 'error' ? state.message : state.kind}</p>
      <PinPanel {...props} write={write} scope={dmScope} players={players} names={names} />
    </>
  )
}

function renderPanel(
  pin: PinView,
  map: MapView = testMap({ pins: [pin] }),
  extra: Partial<PinPanelProps> = {},
) {
  const callbacks = {
    onClose: vi.fn(),
    onDeleted: vi.fn(),
    onFloorChanged: vi.fn(),
    onFocused: vi.fn(),
  }
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  client.setQueryData(mapKeys.list(dmScope, 'u'), [
    { id: 'map', title: 'The Vale' },
    { id: 'mines-map', title: 'The mines' },
  ])
  const root = createRootRoute({
    component: () => <Harness map={map} pin={pin} focus={null} {...callbacks} {...extra} />,
  })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return callbacks
}

describe('PinPanel', () => {
  beforeEach(() => {
    updatePin.mockReset()
    updatePin.mockResolvedValue(testMap())
    deletePin.mockReset()
    deletePin.mockResolvedValue(testMap())
  })

  it('saves the label on Enter, once, and refuses an empty one', async () => {
    const user = userEvent.setup()
    renderPanel(testPin('a', { label: 'Tower' }))
    const label = await screen.findByRole('textbox', { name: 'Label' })
    await user.clear(label)
    await user.type(label, 'Old tower{Enter}')
    await user.tab()
    expect(updatePin).toHaveBeenCalledTimes(1)
    expect(updatePin).toHaveBeenCalledWith('a', { label: 'Old tower' })

    await user.clear(label)
    await user.tab()
    expect(updatePin).toHaveBeenCalledTimes(1)
    expect(screen.getByRole('textbox', { name: 'Label' })).toHaveAccessibleDescription(
      'Pin labels are 1–100 characters on one line.',
    )
  })

  it('shows a refused label at the field', async () => {
    const user = userEvent.setup()
    updatePin.mockRejectedValue(new ApiRequestError(422, 'invalid_pin_label', 'bad', 'label'))
    renderPanel(testPin('a', { label: 'Tower' }))
    const label = await screen.findByRole('textbox', { name: 'Label' })
    await user.type(label, '!{Enter}')
    await waitFor(() =>
      expect(label).toHaveAccessibleDescription('Pin labels are 1–100 characters on one line.'),
    )
    expect(screen.getByTestId('status')).toHaveTextContent('Pin labels are 1–100 characters')
  })

  it('shows the label on the map or not', async () => {
    const user = userEvent.setup()
    renderPanel(testPin('a'))
    await user.click(await screen.findByRole('checkbox', { name: 'Show the label on the map' }))
    expect(updatePin).toHaveBeenCalledWith('a', { showLabel: false })
  })

  it('chooses an icon and a colour, or goes back to the group’s', async () => {
    const user = userEvent.setup()
    const map = testMap({ groups: [testGroup('towns', { icon: 'castle', color: 'moss' })] })
    renderPanel(testPin('a', { groupId: 'towns', icon: 'skull', color: 'wax' }), map)

    expect(await screen.findByRole('radio', { name: 'Danger' })).toBeChecked()
    await user.click(screen.getByRole('radio', { name: 'Tavern' }))
    await waitFor(() => expect(updatePin).toHaveBeenLastCalledWith('a', { icon: 'beer' }))
    await user.click(screen.getByRole('radio', { name: 'Group’s: Castle' }))
    await waitFor(() => expect(updatePin).toHaveBeenLastCalledWith('a', { icon: null }))

    await user.click(screen.getByRole('radio', { name: 'Sea blue' }))
    await waitFor(() => expect(updatePin).toHaveBeenLastCalledWith('a', { color: 'sea' }))
    await user.click(screen.getByRole('radio', { name: 'Group’s: Moss' }))
    await waitFor(() => expect(updatePin).toHaveBeenLastCalledWith('a', { color: null }))
  })

  it('saves the icon the arrow keys rest on, once, and shows it meanwhile', async () => {
    const user = userEvent.setup()
    renderPanel(testPin('a', { icon: 'skull' }))
    await user.click(await screen.findByRole('radio', { name: 'Danger' }))
    await user.keyboard('{ArrowRight}{ArrowRight}')
    // Shown as chosen at once, without waiting for (or jumping back before) the reply.
    expect(screen.getByRole('radio', { name: 'Fort' })).toBeChecked()
    await waitFor(() => expect(updatePin).toHaveBeenCalledWith('a', { icon: 'shield' }))
    expect(updatePin).toHaveBeenCalledTimes(1)
  })

  it('sends the panel’s saves one at a time, in order', async () => {
    const user = userEvent.setup()
    const replies: ((view: MapView) => void)[] = []
    updatePin.mockImplementation(() => new Promise<MapView>((resolve) => replies.push(resolve)))
    renderPanel(testPin('a'))
    await user.click(await screen.findByRole('checkbox', { name: 'Show the label on the map' }))
    const label = screen.getByRole('textbox', { name: 'Label' })
    await user.clear(label)
    await user.type(label, 'Old tower{Enter}')
    // The label waits for the first save's reply.
    expect(updatePin).toHaveBeenCalledTimes(1)
    replies[0]?.(testMap())
    await waitFor(() => expect(updatePin).toHaveBeenCalledTimes(2))
    expect(updatePin).toHaveBeenLastCalledWith('a', { label: 'Old tower' })
    replies[1]?.(testMap())
  })

  it('names the defaults for a pin without a group', async () => {
    renderPanel(testPin('a'))
    expect(await screen.findByRole('radio', { name: 'Default: Pin' })).toBeChecked()
    expect(screen.getByRole('radio', { name: 'Default: Ink' })).toBeChecked()
  })

  it('saves the description after a pause in typing, and an empty one as none', async () => {
    renderPanel(testPin('a'))
    await screen.findByRole('textbox', { name: 'Label' })
    const doc = { type: 'doc', content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Ruins' }] }] }
    description.onChange(doc)
    await waitFor(() => expect(updatePin).toHaveBeenCalledWith('a', { description: doc }), { timeout: 3000 })

    description.onChange({ type: 'doc', content: [{ type: 'paragraph' }] })
    await waitFor(() => expect(updatePin).toHaveBeenLastCalledWith('a', { description: null }), {
      timeout: 3000,
    })
  })

  it('keeps the description’s toolbar below the app header until the panel scrolls on its own', async () => {
    renderPanel(testPin('a'))
    await screen.findByRole('textbox', { name: 'Label' })
    // Below xl the page scrolls, under the sticky 3.5rem header; from xl the side column does.
    expect(description.toolbarClassName).toBe('top-14 xl:top-0')
  })

  it('moves the pin to another floor and into a group', async () => {
    const user = userEvent.setup()
    const map = testMap({ layers: [testFloor('Mines')], groups: [testGroup('Towns')] })
    const callbacks = renderPanel(testPin('a'), map)
    await user.selectOptions(await screen.findByRole('combobox', { name: 'Floor' }), 'Mines')
    expect(updatePin).toHaveBeenCalledWith('a', { floorId: 'Mines' })
    await waitFor(() => expect(callbacks.onFloorChanged).toHaveBeenCalledWith('Mines'))

    await user.selectOptions(screen.getByRole('combobox', { name: 'Group' }), 'Towns')
    expect(updatePin).toHaveBeenLastCalledWith('a', { groupId: 'Towns' })
  })

  it('moves the pin by its position, within the image', async () => {
    const user = userEvent.setup()
    renderPanel(testPin('a'))
    const x = await screen.findByRole('textbox', { name: 'From the left (px)' })
    await user.clear(x)
    await user.type(x, '640{Enter}')
    expect(updatePin).toHaveBeenCalledWith('a', { x: 640 })

    const y = screen.getByRole('textbox', { name: 'From the top (px)' })
    await user.clear(y)
    await user.type(y, '5000{Enter}')
    expect(updatePin).toHaveBeenCalledTimes(1)
    expect(y).toHaveAccessibleDescription('Enter a number from 0 to 1000.')
  })

  it('reveals a sealed pin to all players in one click', async () => {
    const user = userEvent.setup()
    renderPanel(testPin('a', {}, mira))
    expect(await screen.findByText('Visible to Mira')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Reveal to all players' }))
    expect(updatePin).toHaveBeenCalledWith('a', { audience: ALL })
  })

  it('says when every player can see the pin', async () => {
    renderPanel(testPin('a', {}, ALL))
    expect(await screen.findByText('All players can see this pin.')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: 'Reveal to all players' })).not.toBeInTheDocument()
  })

  it('waits for a player to be ticked before saving “specific players”', async () => {
    const user = userEvent.setup()
    renderPanel(testPin('a'))
    const audience = await screen.findByRole('group', { name: 'Who can see this pin' })
    await user.click(within(audience).getByRole('radio', { name: 'Specific players' }))
    expect(updatePin).not.toHaveBeenCalled()
    await user.click(within(audience).getByRole('checkbox', { name: 'Mira' }))
    expect(updatePin).toHaveBeenCalledWith('a', { audience: mira })
  })

  it('shows what a group narrows the pin to', async () => {
    const map = testMap({
      groups: [testGroup('towns', { dm: { audience: mira, effectiveAudience: mira } })],
    })
    renderPanel(testPin('a', { groupId: 'towns' }, ALL), map)
    const audience = await screen.findByRole('group', { name: 'Who can see this pin' })
    expect(audience).toHaveTextContent('Effectively visible to Mira')
  })

  it('deletes the pin after confirming', async () => {
    const user = userEvent.setup()
    const callbacks = renderPanel(testPin('a', { label: 'Old tower' }))
    await user.click(await screen.findByRole('button', { name: 'Delete pin' }))
    expect(await screen.findByRole('dialog', { name: 'Delete “Old tower”?' })).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Delete pin' }))
    expect(deletePin).toHaveBeenCalledWith('a')
    await waitFor(() => expect(callbacks.onDeleted).toHaveBeenCalled())
  })

  it('goes back to the list', async () => {
    const user = userEvent.setup()
    const callbacks = renderPanel(testPin('a'))
    await user.click(await screen.findByRole('button', { name: 'All pins' }))
    expect(callbacks.onClose).toHaveBeenCalled()
  })

  it('focuses and selects the label of a pin just added', async () => {
    const callbacks = renderPanel(testPin('a', { label: 'New pin' }), undefined, { focus: 'label' })
    const label = await screen.findByRole('textbox', { name: 'Label' })
    await waitFor(() => expect(label).toHaveFocus())
    expect((label as HTMLInputElement).selectionEnd).toBe('New pin'.length)
    expect(callbacks.onFocused).toHaveBeenCalled()
  })
})

describe('PinPanel link', () => {
  beforeEach(() => {
    updatePin.mockReset()
    updatePin.mockResolvedValue(testMap())
  })

  const linkedPage = { id: 'p', title: 'Emberfall', slug: 'emberfall', kind: 'site' as const }

  it('shows the linked page and unlinks it', async () => {
    const user = userEvent.setup()
    renderPanel(
      testPin('a', {
        linkPage: linkedPage,
        dm: { audience: ALL, effectiveAudience: ALL, link: { page: 'p' }, linkStatus: 'ok' },
      }),
    )
    expect(await screen.findByRole('radio', { name: 'A page' })).toBeChecked()
    expect(screen.getByText('Emberfall')).toBeInTheDocument()
    expect(screen.getByRole('link', { name: 'Edit Emberfall' })).toHaveAttribute('href', '/edit/p')
    await user.click(screen.getByRole('radio', { name: 'Its description' }))
    expect(updatePin).toHaveBeenCalledWith('a', { link: null })
  })

  it.each([
    ['narrower', { page: 'p' }, 'Some players who can see this pin can’t see the linked page.'],
    ['deleted', { page: 'p' }, 'The linked page is in the trash.'],
    ['missing', { page: 'p' }, 'The linked page no longer exists.'],
    ['narrower', { map: 'mines-map' }, 'Some players who can see this pin can’t see the linked map.'],
    ['missing', { map: 'gone' }, 'The linked map no longer exists.'],
  ] as const)('explains a %s link to %o', async (linkStatus, link, text) => {
    renderPanel(testPin('a', { dm: { audience: ALL, effectiveAudience: ALL, link, linkStatus } }))
    expect(await screen.findByText(text, { exact: false })).toBeInTheDocument()
  })

  it('titles a page created from the pin like the label just typed, before its save is in', async () => {
    const user = userEvent.setup()
    updatePin.mockReturnValue(new Promise(() => undefined))
    renderPanel(testPin('a', { label: 'New pin' }))
    const label = await screen.findByRole('textbox', { name: 'Label' })
    await user.clear(label)
    await user.type(label, 'Tower of Dawn')
    // Leaving the field saves the label; the button opens the dialog before the reply.
    await user.click(screen.getByRole('button', { name: 'Create page from pin' }))
    expect(updatePin).toHaveBeenCalledWith('a', { label: 'Tower of Dawn' })
    const dialog = await screen.findByRole('dialog', { name: 'Create a page from this pin' })
    expect(within(dialog).getByRole('textbox', { name: 'Title' })).toHaveValue('Tower of Dawn')
  })

  it('links another map of the universe, never this one', async () => {
    const user = userEvent.setup()
    renderPanel(testPin('a'))
    await user.click(await screen.findByRole('radio', { name: 'Another map' }))
    const select = screen.getByRole('combobox', { name: 'Linked map' })
    expect(within(select).queryByRole('option', { name: 'The Vale' })).not.toBeInTheDocument()
    await user.selectOptions(select, 'The mines')
    expect(updatePin).toHaveBeenCalledWith('a', { link: { map: 'mines-map' } })
  })
})
