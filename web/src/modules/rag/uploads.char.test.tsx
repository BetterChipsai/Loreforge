/**
 * An upload's row in the library, state by state: what it shows while the file is sent, and that
 * nothing of the sending is left once the service reads the book.
 */
import '@/i18n'
import './i18n'

import { act, fireEvent, screen, within } from '@testing-library/react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { RagJob } from './api/client'
import { LibraryPanel } from './LibraryPanel'
import { jobQueued, ok, renderWithClient, status } from './testing'

const { GET, POST, uploadBook } = vi.hoisted(() => ({ GET: vi.fn(), POST: vi.fn(), uploadBook: vi.fn() }))
vi.mock('./api/fetch', () => ({ ragFetch: { GET, POST, DELETE: vi.fn() } }))
vi.mock('./api/upload', async (original) => ({
  ...(await original<typeof import('./api/upload')>()),
  uploadBook,
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

function pdf(name: string, size: number): File {
  const file = new File(['%PDF-1.7\n'], name, { type: 'application/pdf' })
  Object.defineProperty(file, 'size', { value: size })
  return file
}

/** Strips React's generated ids, which differ from one render tree to the next. */
const markup = (element: Element) => element.innerHTML.replace(/_r_[0-9a-z]+_/g, 'ID')

describe('an upload’s row', () => {
  let progress: (loaded: number, total: number) => void
  let finish: (job: RagJob) => void

  beforeEach(() => {
    GET.mockReset()
    POST.mockReset()
    uploadBook.mockReset()
    GET.mockImplementation((path: string) =>
      // The job stays queued for as long as the test looks.
      Promise.resolve(ok(path === '/api/v1/rag/jobs' ? [] : jobQueued)),
    )
    POST.mockResolvedValue(ok(undefined, 204))
    uploadBook.mockImplementation((_file: File, onProgress: typeof progress) => {
      progress = onProgress
      return { done: new Promise<RagJob>((resolve) => (finish = resolve)), abort: vi.fn() }
    })
  })

  async function upload(file: File) {
    renderWithClient(<LibraryPanel status={status} />)
    fireEvent.change(screen.getByLabelText('PDF files'), { target: { files: [file] } })
    await screen.findByRole('progressbar')
    return screen.getByText(file.name).closest('li')!
  }

  it('shows the bytes sent while uploading, and only the job once the book is read', async () => {
    const row = await upload(pdf('New Grimoire.pdf', 4096))
    const bar = within(row).getByRole('progressbar', { name: 'Upload of New Grimoire.pdf' })
    expect(bar).toHaveAttribute('value', '0')
    expect(bar).toHaveAttribute('max', '4096')
    expect(within(row).getByText('Uploading: 0 %')).toBeInTheDocument()

    act(() => progress(1024, 4096))
    expect(bar).toHaveAttribute('value', '1024')
    expect(within(row).getByText('Uploading: 25 %')).toBeInTheDocument()
    expect(markup(row)).toBe(
      '<div class="flex flex-wrap items-baseline justify-between gap-x-3">' +
        '<span id="ID" class="font-medium break-all">New Grimoire.pdf</span>' +
        '<span class="text-sm text-muted">4 kB</span></div>' +
        '<div class="flex flex-wrap items-center gap-3">' +
        '<progress value="1024" max="4096" aria-label="Upload of New Grimoire.pdf" ' +
        'class="h-2 min-w-40 flex-1 accent-verdigris"></progress>' +
        '<span class="text-sm tabular-nums">Uploading: 25 %</span>' +
        within(row)
          .getByRole('button', { name: 'Abort' })
          .outerHTML.replace(/_r_[0-9a-z]+_/g, 'ID') +
        '</div>',
    )

    // The upload ends before the last progress event said so.
    await act(async () => {
      finish(jobQueued)
      await Promise.resolve()
    })
    expect(await within(row).findByText('Waiting')).toBeInTheDocument()
    expect(within(row).queryByRole('progressbar')).not.toBeInTheDocument()
    expect(within(row).queryByText(/Uploading/)).not.toBeInTheDocument()
    expect(within(row).queryByRole('button')).not.toBeInTheDocument()
    expect(markup(row)).toBe(
      '<div class="flex flex-wrap items-baseline justify-between gap-x-3">' +
        '<span id="ID" class="font-medium break-all">New Grimoire.pdf</span>' +
        '<span class="text-sm text-muted">4 kB</span></div>' +
        within(row).getByRole('status').outerHTML,
    )
    expect(within(row).getByRole('status')).toHaveTextContent(/^Waiting$/)
    expect(GET).toHaveBeenCalledWith('/api/v1/rag/jobs/{id}', { params: { path: { id: jobQueued.id } } })
  })

  it('reads the same whether or not every byte was reported before the end', async () => {
    const row = await upload(pdf('New Grimoire.pdf', 4096))
    act(() => progress(4096, 4096))
    expect(within(row).getByText('Uploading: 100 %')).toBeInTheDocument()
    await act(async () => {
      finish(jobQueued)
      await Promise.resolve()
    })
    expect(await within(row).findByText('Waiting')).toBeInTheDocument()
    expect(row.children).toHaveLength(2)
    expect(within(row).queryByRole('progressbar')).not.toBeInTheDocument()
    expect(row).toHaveTextContent(/^New Grimoire\.pdf4 kBWaiting$/)
  })
})
