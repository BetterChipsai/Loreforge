import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { createMemoryHistory, createRootRoute, createRouter, RouterProvider } from '@tanstack/react-router'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import type { ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError } from '@/api/client'
import type { AreaView, MapView, PinView } from '@/api/maps'

import { CreatePageDialog } from './CreatePageDialog'
import { AREA_PAGE_KIND, PIN_PAGE_KIND } from './editorModel'
import { PartLinkField } from './PartLinkField'
import { dmScope, testArea, testMap, testPin } from './testing'
import { useMapWrites } from './writes'

const updatePin = vi.hoisted(() => vi.fn())
const updateArea = vi.hoisted(() => vi.fn())
vi.mock('@/api/maps', async (original) => ({
  ...(await original<typeof import('@/api/maps')>()),
  updatePin,
  updateArea,
}))
const createPage = vi.hoisted(() => vi.fn())
vi.mock('./createPage', () => ({ createPage }))

const vale = { id: 'vale', title: 'The Vale', slug: 'the-vale', kind: 'region' as const }

/** The pin panel's link field, as PinPanel sets it up. */
function Harness({ map, pin }: { map: MapView; pin: PinView }) {
  const { write, state } = useMapWrites(dmScope)
  return (
    <>
      <p data-testid="status">{state.kind === 'saved' ? state.message : state.kind}</p>
      <PartLinkField
        map={map}
        part={pin}
        noun="pin"
        label={pin.label}
        scope={dmScope}
        write={write}
        saveLink={(link) => updatePin(pin.id, { link }) as Promise<MapView>}
        defaultKind={PIN_PAGE_KIND}
        doneMessage={(title) => `Created the page “${title}” and linked the pin to it.`}
      />
    </>
  )
}

function renderWith(component: () => ReactNode) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } })
  client.setQueryData(['me'], { id: 'dm', username: 'dm', displayName: 'DM', role: 'dm' })
  const root = createRootRoute({ component })
  const router = createRouter({ routeTree: root, history: createMemoryHistory() })
  render(
    <QueryClientProvider client={client}>
      <RouterProvider router={router} />
    </QueryClientProvider>,
  )
}

function renderField(pin: PinView, map: MapView = testMap({ depicts: vale })) {
  renderWith(() => <Harness map={map} pin={pin} />)
}

describe('Create page from pin', () => {
  beforeEach(() => {
    createPage.mockReset()
    createPage.mockResolvedValue({ id: 'new', title: 'Old tower' })
    updatePin.mockReset()
    updatePin.mockResolvedValue(testMap())
  })

  it('creates a site titled like the pin, under the depicted page, and links the pin to it', async () => {
    const user = userEvent.setup()
    renderField(testPin('a', { label: 'Old tower' }))
    await user.click(await screen.findByRole('button', { name: 'Create page from pin' }))

    const dialog = await screen.findByRole('dialog', { name: 'Create a page from this pin' })
    expect(dialog).toHaveAccessibleDescription(
      'The new page is visible only to DMs until you publish it. The pin then links to it.',
    )
    expect(screen.getByRole('textbox', { name: 'Title' })).toHaveValue('Old tower')
    expect(screen.getByRole('radio', { name: 'Site' })).toBeChecked()
    expect(screen.getByText('It goes under The Vale, the place this map shows.')).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Create and link' }))
    // No audience: new pages are DM-only (INV-6).
    expect(createPage).toHaveBeenCalledWith({
      universeId: 'u',
      title: 'Old tower',
      kind: 'site',
      parentId: 'vale',
    })
    await waitFor(() => expect(updatePin).toHaveBeenCalledWith('a', { link: { page: 'new' } }))
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(screen.getByTestId('status')).toHaveTextContent(
      'Created the page “Old tower” and linked the pin to it.',
    )
    expect(screen.getByRole('radio', { name: 'A page' })).toBeChecked()
  })

  it('creates other kinds at the top level when they can’t sit under the depicted page', async () => {
    const user = userEvent.setup()
    renderField(testPin('a', { label: 'Old tower' }))
    await user.click(await screen.findByRole('button', { name: 'Create page from pin' }))
    await user.click(await screen.findByRole('radio', { name: 'Character' }))
    expect(screen.getByText('It goes at the top level.')).toBeInTheDocument()
    const title = screen.getByRole('textbox', { name: 'Title' })
    await user.clear(title)
    await user.type(title, 'The hermit')
    await user.click(screen.getByRole('button', { name: 'Create and link' }))
    expect(createPage).toHaveBeenCalledWith({ universeId: 'u', title: 'The hermit', kind: 'character' })
  })

  it('creates at the top level when the map depicts no page', async () => {
    const user = userEvent.setup()
    renderField(testPin('a', { label: 'Old tower' }), testMap())
    await user.click(await screen.findByRole('button', { name: 'Create page from pin' }))
    expect(await screen.findByText('It goes at the top level.')).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Create and link' }))
    expect(createPage).toHaveBeenCalledWith({ universeId: 'u', title: 'Old tower', kind: 'site' })
  })

  it('shows a refused title at the field', async () => {
    const user = userEvent.setup()
    createPage.mockRejectedValue(new ApiRequestError(422, 'invalid_title', 'bad', 'title'))
    renderField(testPin('a', { label: 'Old tower' }))
    await user.click(await screen.findByRole('button', { name: 'Create page from pin' }))
    await user.click(await screen.findByRole('button', { name: 'Create and link' }))
    expect(await screen.findByRole('textbox', { name: 'Title' })).toHaveAccessibleDescription(
      'Titles are 1–200 characters.',
    )
    expect(updatePin).not.toHaveBeenCalled()
  })

  it('only links again when the page was made but linking failed', async () => {
    const user = userEvent.setup()
    updatePin.mockRejectedValueOnce(new ApiRequestError(0, 'network', 'down'))
    renderField(testPin('a', { label: 'Old tower' }))
    await user.click(await screen.findByRole('button', { name: 'Create page from pin' }))
    await user.click(await screen.findByRole('button', { name: 'Create and link' }))
    expect(
      await screen.findByText(/The page “Old tower” was created, but the pin couldn’t be linked to it\./),
    ).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Link the pin again' }))
    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(createPage).toHaveBeenCalledTimes(1)
    expect(updatePin).toHaveBeenCalledTimes(2)
    expect(updatePin).toHaveBeenLastCalledWith('a', { link: { page: 'new' } })
  })
})

describe('Create page from area', () => {
  beforeEach(() => {
    createPage.mockReset()
    createPage.mockResolvedValue({ id: 'new', title: 'Emberreach' })
    updateArea.mockReset()
    updateArea.mockResolvedValue(testMap())
  })

  /** The dialog as an area's link field opens it: a region, with the area's copy. */
  function AreaDialog({ area, onClose }: { area: AreaView; onClose: () => void }) {
    const { write, state } = useMapWrites(dmScope)
    return (
      <>
        <p data-testid="status">{state.kind === 'saved' ? state.message : state.kind}</p>
        <CreatePageDialog
          map={testMap({ depicts: vale })}
          title={area.label}
          defaultKind={AREA_PAGE_KIND}
          copy="createAreaPage"
          link={(pageId, done) =>
            write(
              () => updateArea(area.id, { link: { page: pageId } }) as Promise<MapView>,
              (reply) => reply,
              done,
            )
          }
          doneMessage={(title) => `Linked the area to “${title}”.`}
          onClose={onClose}
          onLinked={() => undefined}
        />
      </>
    )
  }

  it('makes a region under the depicted region, in the area’s words, and links the area', async () => {
    const user = userEvent.setup()
    const onClose = vi.fn()
    renderWith(() => <AreaDialog area={testArea('r', { label: 'Emberreach' })} onClose={onClose} />)

    const dialog = await screen.findByRole('dialog', { name: 'Create a page from this area' })
    expect(dialog).toHaveAccessibleDescription(
      'The new page is visible only to DMs until you publish it. The area then links to it.',
    )
    expect(screen.getByRole('radio', { name: 'Region' })).toBeChecked()
    expect(screen.getByText('It goes under The Vale, the place this map shows.')).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'Create and link' }))
    expect(createPage).toHaveBeenCalledWith({
      universeId: 'u',
      title: 'Emberreach',
      kind: 'region',
      parentId: 'vale',
    })
    await waitFor(() => expect(updateArea).toHaveBeenCalledWith('r', { link: { page: 'new' } }))
    await waitFor(() => expect(onClose).toHaveBeenCalled())
    expect(screen.getByTestId('status')).toHaveTextContent('Linked the area to “Emberreach”.')
  })

  it('says the area couldn’t be linked, and only links again', async () => {
    const user = userEvent.setup()
    updateArea.mockRejectedValueOnce(new ApiRequestError(0, 'network', 'down'))
    renderWith(() => <AreaDialog area={testArea('r', { label: 'Emberreach' })} onClose={vi.fn()} />)
    await user.click(await screen.findByRole('button', { name: 'Create and link' }))
    expect(
      await screen.findByText(/The page “Emberreach” was created, but the area couldn’t be linked to it\./),
    ).toBeInTheDocument()
    await user.click(screen.getByRole('button', { name: 'Link the area again' }))
    await waitFor(() => expect(updateArea).toHaveBeenCalledTimes(2))
    expect(createPage).toHaveBeenCalledTimes(1)
  })
})
