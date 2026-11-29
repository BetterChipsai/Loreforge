import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { JSONContent } from '@tiptap/core'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError } from '@/api/client'
import type { Audience } from '@/api/content'
import { type AreaShape, type AreaView, mapKeys, type MapView } from '@/api/maps'
import { MAX_AREA_POINTS } from '@/maps/areaGeometry'

import { AreaPanel, type AreaPanelProps } from './AreaPanel'
import { ALL, dmScope, names, players, testArea, testFloor, testGroup, testMap } from './testing'
import { useMapWrites } from './writes'

const updateArea = vi.hoisted(() => vi.fn())
const deleteArea = vi.hoisted(() => vi.fn())
vi.mock('@/api/maps', async (original) => ({
  ...(await original<typeof import('@/api/maps')>()),
  updateArea,
  deleteArea,
}))
const createPage = vi.hoisted(() => vi.fn())
vi.mock('./createPage', () => ({ createPage }))
// TipTap needs a real layout engine; the stand-in hands the test the editor's change callback.
const description = vi.hoisted(() => {
  const standIn: { onChange: (doc: JSONContent) => void } = { onChange: () => undefined }
  return standIn
})
vi.mock('@/editor/RichTextEditor', async () => {
  const { useLayoutEffect } = await import('react')
  return {
    RichTextEditor: ({ onChange }: { onChange: (doc: JSONContent) => void }) => {
      useLayoutEffect(() => {
        description.onChange = onChange
      })
      return null
    },
  }
})

const mira: Audience = { kind: 'players', players: ['mira'] }
const vale = { id: 'vale', title: 'The Vale', slug: 'the-vale', kind: 'region' as const }

function Harness(props: Omit<AreaPanelProps, 'write' | 'hold' | 'scope' | 'players' | 'names'>) {
  const { write, hold, state } = useMapWrites(dmScope)
  return (
    <>
      <p data-testid="status">
        {state.kind === 'error' || state.kind === 'saved' ? state.message : state.kind}
      </p>
      <AreaPanel {...props} write={write} hold={hold} scope={dmScope} players={players} names={names} />
    </>
  )
}

function renderPanel(
  area: AreaView,
  map: MapView = testMap({ areas: [area] }),
  extra: Partial<AreaPanelProps> = {},
) {
  const callbacks = { onClose: vi.fn(), onDeleted: vi.fn(), onFloorChanged: vi.fn(), onFocused: vi.fn() }
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  client.setQueryData(mapKeys.list(dmScope, 'u'), [{ id: 'map', title: 'The Vale' }])
  const root = createRootRoute({
    component: () => <Harness map={map} area={area} focus={null} {...callbacks} {...extra} />,
  })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
  return callbacks
}

const triangle: AreaShape = {
  kind: 'polygon',
  points: [
    { x: 100, y: 100 },
    { x: 300, y: 100 },
    { x: 200, y: 300 },
  ],
}

/** The shape group's text fields, by the group ("Corner 2", "Size") and their own label. */
function numberIn(group: string, label: string): HTMLElement {
  return within(screen.getByRole('group', { name: group })).getByRole('textbox', { name: label })
}

async function retype(user: ReturnType<typeof userEvent.setup>, field: HTMLElement, text: string) {
  await user.clear(field)
  await user.type(field, `${text}{Enter}`)
}

describe('AreaPanel', () => {
  beforeEach(() => {
    updateArea.mockReset()
    updateArea.mockResolvedValue(testMap())
    deleteArea.mockReset()
    deleteArea.mockResolvedValue(testMap())
    createPage.mockReset()
    createPage.mockResolvedValue({ id: 'new', title: 'Emberreach' })
  })

  it('saves the label on Enter, once, and only the label', async () => {
    const user = userEvent.setup()
    renderPanel(testArea('r', { label: 'Vale' }))
    expect(await screen.findByRole('heading', { name: 'Edit area' })).toBeInTheDocument()
    const label = screen.getByRole('textbox', { name: 'Label' })
    await user.clear(label)
    await user.type(label, 'Emberreach{Enter}')
    await user.tab()
    expect(updateArea).toHaveBeenCalledExactlyOnceWith('r', { label: 'Emberreach' })
  })

  it('has colours but no icons, saved after a pause, or the group’s again', async () => {
    const user = userEvent.setup()
    const map = testMap({ groups: [testGroup('towns', { color: 'moss' })] })
    renderPanel(testArea('r', { groupId: 'towns', color: 'wax' }), map)
    expect(await screen.findByRole('radio', { name: 'Wax red' })).toBeChecked()
    expect(screen.queryByRole('group', { name: 'Icon' })).not.toBeInTheDocument()
    await user.click(screen.getByRole('radio', { name: 'Sea blue' }))
    await waitFor(() => expect(updateArea).toHaveBeenLastCalledWith('r', { color: 'sea' }))
    await user.click(screen.getByRole('radio', { name: 'Group’s: Moss' }))
    await waitFor(() => expect(updateArea).toHaveBeenLastCalledWith('r', { color: null }))
  })

  it('saves the description after a pause in typing', async () => {
    renderPanel(testArea('r'))
    expect(await screen.findByText(/Shown when someone opens the area/)).toBeInTheDocument()
    const doc = { type: 'doc', content: [{ type: 'paragraph', content: [{ type: 'text', text: 'Bogs' }] }] }
    description.onChange(doc)
    await waitFor(() => expect(updateArea).toHaveBeenCalledWith('r', { description: doc }), { timeout: 3000 })
  })

  it('makes a region from the area, under the region the map shows', async () => {
    const user = userEvent.setup()
    renderPanel(testArea('r', { label: 'Emberreach' }), testMap({ depicts: vale }))
    await user.click(await screen.findByRole('button', { name: 'Create page from area' }))
    const dialog = await screen.findByRole('dialog', { name: 'Create a page from this area' })
    expect(within(dialog).getByRole('radio', { name: 'Region' })).toBeChecked()
    expect(within(dialog).getByText('It goes under The Vale, the place this map shows.')).toBeInTheDocument()
    await user.click(within(dialog).getByRole('button', { name: 'Create and link' }))
    expect(createPage).toHaveBeenCalledWith({
      universeId: 'u',
      title: 'Emberreach',
      kind: 'region',
      parentId: 'vale',
    })
    await waitFor(() => expect(updateArea).toHaveBeenCalledWith('r', { link: { page: 'new' } }))
    await waitFor(() =>
      expect(screen.getByTestId('status')).toHaveTextContent(
        'Created the page “Emberreach” and linked the area to it.',
      ),
    )
  })

  it('makes a region at the top level when the map shows a site', async () => {
    const user = userEvent.setup()
    const town = { id: 'town', title: 'Emberfall', slug: 'emberfall', kind: 'site' as const }
    renderPanel(testArea('r', { label: 'Emberreach' }), testMap({ depicts: town }))
    await user.click(await screen.findByRole('button', { name: 'Create page from area' }))
    expect(await screen.findByText('It goes at the top level.')).toBeInTheDocument()
  })

  it('moves the area to another floor and into a group', async () => {
    const user = userEvent.setup()
    const map = testMap({ layers: [testFloor('Mines')], groups: [testGroup('Towns')] })
    const callbacks = renderPanel(testArea('r'), map)
    await user.selectOptions(await screen.findByRole('combobox', { name: 'Floor' }), 'Mines')
    expect(updateArea).toHaveBeenCalledWith('r', { floorId: 'Mines' })
    await waitFor(() => expect(callbacks.onFloorChanged).toHaveBeenCalledWith('Mines'))
    await user.selectOptions(screen.getByRole('combobox', { name: 'Group' }), 'Towns')
    expect(updateArea).toHaveBeenLastCalledWith('r', { groupId: 'Towns' })
  })

  it('reveals a sealed area in one click, and shows what its group narrows it to', async () => {
    const user = userEvent.setup()
    const map = testMap({ groups: [testGroup('towns', { dm: { audience: mira, effectiveAudience: mira } })] })
    renderPanel(testArea('r', { groupId: 'towns' }, mira), map)
    expect(await screen.findByText('Visible to Mira')).toBeInTheDocument()
    const audience = screen.getByRole('group', { name: 'Who can see this area' })
    await user.click(within(audience).getByRole('radio', { name: 'All players' }))
    expect(updateArea).toHaveBeenCalledWith('r', { audience: ALL })
    expect(audience).toHaveTextContent('Effectively visible to Mira')
  })

  it('reveals a sealed area with the one-click reveal above the fields', async () => {
    const user = userEvent.setup()
    renderPanel(testArea('r', {}, mira))
    await user.click(await screen.findByRole('button', { name: 'Reveal to all players' }))
    expect(updateArea).toHaveBeenCalledExactlyOnceWith('r', { audience: ALL })
  })

  it('shows the saved colour again when a new one is refused', async () => {
    const user = userEvent.setup()
    updateArea.mockRejectedValue(new ApiRequestError(0, 'network', 'down'))
    renderPanel(testArea('r', { color: 'wax' }))
    await user.click(await screen.findByRole('radio', { name: 'Sea blue' }))
    await waitFor(() => expect(updateArea).toHaveBeenCalledWith('r', { color: 'sea' }))
    await waitFor(() => expect(screen.getByRole('radio', { name: 'Wax red' })).toBeChecked())
  })

  it('titles a page made from the area like the label just typed, its save still under way', async () => {
    const user = userEvent.setup()
    updateArea.mockReturnValue(new Promise(() => undefined))
    renderPanel(testArea('r', { label: 'New area' }), testMap({ depicts: vale }))
    const label = await screen.findByRole('textbox', { name: 'Label' })
    await user.clear(label)
    await user.type(label, 'Emberreach{Enter}')
    await user.click(screen.getByRole('button', { name: 'Create page from area' }))
    const dialog = await screen.findByRole('dialog', { name: 'Create a page from this area' })
    expect(within(dialog).getByRole('textbox', { name: /title/i })).toHaveValue('Emberreach')
  })

  it('says when every player can see the area', async () => {
    renderPanel(testArea('r', {}, ALL))
    expect(await screen.findByText('All players can see this area.')).toBeInTheDocument()
  })

  it('deletes the area after confirming', async () => {
    const user = userEvent.setup()
    const callbacks = renderPanel(testArea('r', { label: 'Witchwood' }))
    await user.click(await screen.findByRole('button', { name: 'Delete area' }))
    const dialog = await screen.findByRole('dialog', { name: 'Delete “Witchwood”?' })
    expect(dialog).toHaveTextContent('The area disappears from the map for everyone.')
    await user.click(within(dialog).getByRole('button', { name: 'Delete area' }))
    expect(deleteArea).toHaveBeenCalledWith('r')
    await waitFor(() => expect(callbacks.onDeleted).toHaveBeenCalled())
    expect(screen.getByTestId('status')).toHaveTextContent('Deleted the area “Witchwood”.')
  })

  it('sends the panel’s saves one at a time, in order', async () => {
    const user = userEvent.setup()
    const replies: ((view: MapView) => void)[] = []
    updateArea.mockImplementation(() => new Promise<MapView>((resolve) => replies.push(resolve)))
    renderPanel(testArea('r'))
    await user.click(await screen.findByRole('checkbox', { name: 'Show the label on the map' }))
    await retype(user, numberIn('Size', 'Width (px)'), '250')
    expect(updateArea).toHaveBeenCalledTimes(1)
    replies[0]?.(testMap())
    await waitFor(() => expect(updateArea).toHaveBeenCalledTimes(2))
    expect(updateArea).toHaveBeenLastCalledWith('r', {
      shape: { kind: 'rectangle', x: 100, y: 100, width: 250, height: 100 },
    })
    replies[1]?.(testMap())
  })

  it('focuses and selects the label of an area just drawn', async () => {
    const callbacks = renderPanel(testArea('r', { label: 'New area' }), undefined, { focus: 'label' })
    const label = await screen.findByRole('textbox', { name: 'Label' })
    await waitFor(() => expect(label).toHaveFocus())
    expect(callbacks.onFocused).toHaveBeenCalled()
  })
})

describe('the shape as numbers', () => {
  beforeEach(() => {
    updateArea.mockReset()
    updateArea.mockResolvedValue(testMap())
  })

  async function openCorners(user: ReturnType<typeof userEvent.setup>) {
    await user.click(await screen.findByText('Corners as numbers'))
  }

  it('sends a polygon’s whole shape, rounded, when one corner changes', async () => {
    const user = userEvent.setup()
    renderPanel(testArea('r', { shape: triangle }))
    await openCorners(user)
    await retype(user, numberIn('Corner 2', 'From the left (px)'), '320,6')
    expect(updateArea).toHaveBeenCalledExactlyOnceWith('r', {
      shape: {
        kind: 'polygon',
        points: [
          { x: 100, y: 100 },
          { x: 321, y: 100 },
          { x: 200, y: 300 },
        ],
      },
    })
  })

  it('removes corners down to three, and adds one in the middle of the closing edge', async () => {
    const user = userEvent.setup()
    renderPanel(testArea('r', { shape: triangle }))
    await openCorners(user)
    const remove = screen.getByRole('button', { name: 'Remove corner 1' })
    // Not `disabled`: focus stays on it, and it says why.
    expect(remove).toHaveAttribute('aria-disabled', 'true')
    expect(remove).toHaveAccessibleDescription('A polygon needs at least 3 corners.')
    await user.click(remove)
    expect(updateArea).not.toHaveBeenCalled()
    await user.click(screen.getByRole('button', { name: 'Add corner' }))
    // Between the last corner (200, 300) and the first (100, 100).
    expect(updateArea).toHaveBeenCalledExactlyOnceWith('r', {
      shape: { kind: 'polygon', points: [...triangle.points, { x: 150, y: 200 }] },
    })
  })

  it(`offers no corner past ${MAX_AREA_POINTS}`, async () => {
    const user = userEvent.setup()
    const points = Array.from({ length: MAX_AREA_POINTS }, (_, index) => ({
      x: 100 + (index % 2) * 50 + index,
      y: 100 + index,
    }))
    renderPanel(testArea('r', { shape: { kind: 'polygon', points } }))
    await openCorners(user)
    const add = screen.getByRole('button', { name: 'Add corner' })
    expect(add).toHaveAttribute('aria-disabled', 'true')
    await user.click(add)
    expect(updateArea).not.toHaveBeenCalled()
  })

  it('removes a corner of a polygon with more than three', async () => {
    const user = userEvent.setup()
    const square: AreaShape = {
      kind: 'polygon',
      points: [
        { x: 100, y: 100 },
        { x: 300, y: 100 },
        { x: 300, y: 300 },
        { x: 100, y: 300 },
      ],
    }
    renderPanel(testArea('r', { shape: square }))
    await openCorners(user)
    await user.click(screen.getByRole('button', { name: 'Remove corner 2' }))
    expect(updateArea).toHaveBeenCalledExactlyOnceWith('r', {
      shape: {
        kind: 'polygon',
        points: [
          { x: 100, y: 100 },
          { x: 300, y: 300 },
          { x: 100, y: 300 },
        ],
      },
    })
  })

  it('refuses a rectangle wider than the image allows, saying how wide it may be', async () => {
    const user = userEvent.setup()
    renderPanel(testArea('r'))
    const width = await screen.findByRole('textbox', { name: 'Width (px)' })
    await retype(user, width, '1950')
    expect(updateArea).not.toHaveBeenCalled()
    // 2000 px wide, from x = 100.
    expect(width).toHaveAccessibleDescription('Enter a number from 1 to 1900.')
    expect(width).toHaveAttribute('aria-invalid', 'true')
    await retype(user, width, '1900')
    expect(updateArea).toHaveBeenCalledExactlyOnceWith('r', {
      shape: { kind: 'rectangle', x: 100, y: 100, width: 1900, height: 100 },
    })
  })

  it('limits a circle’s radius by where its centre is, and its centre by its radius', async () => {
    const user = userEvent.setup()
    renderPanel(testArea('r', { shape: { kind: 'circle', x: 1900, y: 500, radius: 50 } }))
    const radius = await screen.findByRole('textbox', { name: 'Radius (px)' })
    await retype(user, radius, '150')
    expect(radius).toHaveAccessibleDescription('Enter a number from 1 to 100.')
    const x = numberIn('Centre', 'From the left (px)')
    await retype(user, x, '1980')
    expect(x).toHaveAccessibleDescription('Enter a number from 50 to 1950.')
    expect(updateArea).not.toHaveBeenCalled()
    await retype(user, radius, '80')
    expect(updateArea).toHaveBeenCalledExactlyOnceWith('r', {
      shape: { kind: 'circle', x: 1900, y: 500, radius: 80 },
    })
  })

  it('moves the whole area by so many pixels, stopping at the image’s edge', async () => {
    const user = userEvent.setup()
    renderPanel(testArea('r'))
    const right = await screen.findByRole('textbox', { name: 'To the right (px)' })
    await user.type(right, '-40')
    await user.type(screen.getByRole('textbox', { name: 'Down (px)' }), '5000')
    await user.click(screen.getByRole('button', { name: 'Move' }))
    expect(updateArea).toHaveBeenCalledExactlyOnceWith('r', {
      shape: { kind: 'rectangle', x: 60, y: 900, width: 200, height: 100 },
    })
    await waitFor(() => expect(right).toHaveValue(''))
  })

  it('edits a stored shape that lies partly off the image from where it is pulled onto it', async () => {
    const user = userEvent.setup()
    renderPanel(testArea('r', { shape: { kind: 'rectangle', x: 1900, y: 100, width: 300, height: 100 } }))
    // Shown as the part on the image.
    expect(await screen.findByRole('textbox', { name: 'Width (px)' })).toHaveValue('100')
    await retype(user, numberIn('Size', 'Height (px)'), '120')
    expect(updateArea).toHaveBeenCalledExactlyOnceWith('r', {
      shape: { kind: 'rectangle', x: 1900, y: 100, width: 100, height: 120 },
    })
  })

  it('says why a shape can’t be, with the server’s words, before sending it', async () => {
    const user = userEvent.setup()
    renderPanel(testArea('r', { shape: triangle }))
    await openCorners(user)
    // Onto the line through the other two corners.
    const y = numberIn('Corner 3', 'From the top (px)')
    await retype(user, y, '100')
    expect(updateArea).not.toHaveBeenCalled()
    expect(y).toHaveAccessibleDescription(
      'Keep the whole area on the map image, at least 1 pixel wide and high. A polygon needs 3 to 500 corners, not all on one line.',
    )
  })

  it('shows a refused shape at the field', async () => {
    const user = userEvent.setup()
    updateArea.mockRejectedValue(new ApiRequestError(422, 'map_has_no_image', 'no', 'shape'))
    renderPanel(testArea('r'))
    const height = await screen.findByRole('textbox', { name: 'Height (px)' })
    await retype(user, height, '120')
    await waitFor(() => expect(height).toHaveAccessibleDescription(/^Upload the map’s image and wait/))
  })
})
