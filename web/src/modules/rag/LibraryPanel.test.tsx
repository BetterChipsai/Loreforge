import '@/i18n'
import './i18n'

import { act, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { ApiRequestError, type RagJob } from './api/client'
import { UploadAborted } from './api/upload'
import { LibraryPanel } from './LibraryPanel'
import { fail, jobDone, jobDuplicate, jobFailed, jobQueued, ok, renderWithClient, status } from './testing'

const { GET, POST, uploadBook } = vi.hoisted(() => ({ GET: vi.fn(), POST: vi.fn(), uploadBook: vi.fn() }))
vi.mock('./api/fetch', () => ({ ragFetch: { GET, POST, DELETE: vi.fn() } }))
vi.mock('./api/upload', async (original) => ({
  ...(await original<typeof import('./api/upload')>()),
  uploadBook,
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

const MIB = 1024 * 1024

function pdf(name: string, size = 2048): File {
  const file = new File(['%PDF-1.7\n'], name, { type: 'application/pdf' })
  Object.defineProperty(file, 'size', { value: size })
  return file
}

/** An upload under the test's control: report progress, finish, fail or abort it. */
function controlledUpload() {
  let progress: (loaded: number, total: number) => void = () => undefined
  let finish: (job: RagJob) => void = () => undefined
  let failWith: (error: unknown) => void = () => undefined
  const abort = vi.fn(() => failWith(new UploadAborted()))
  uploadBook.mockImplementationOnce((_file: File, onProgress: typeof progress) => {
    progress = onProgress
    return {
      done: new Promise<RagJob>((resolve, reject) => {
        finish = resolve
        failWith = reject
      }),
      abort,
    }
  })
  return {
    progress: (loaded: number, total: number) => act(() => progress(loaded, total)),
    finish: (job: RagJob) =>
      act(async () => {
        finish(job)
        await Promise.resolve()
      }),
    abort,
  }
}

let jobAnswers: RagJob[] = []

function serve() {
  GET.mockImplementation((path: string) => {
    if (path === '/api/v1/rag/jobs') return Promise.resolve(ok([jobDone, jobFailed, jobDuplicate]))
    if (path === '/api/v1/rag/jobs/{id}') return Promise.resolve(ok(jobAnswers.shift() ?? jobDone))
    return Promise.resolve(fail(404, 'not_found'))
  })
  POST.mockResolvedValue(ok(undefined, 204))
}

async function choose(...files: File[]) {
  // The file input's accept attribute is the browser's hint only: the panel checks the files itself.
  const user = userEvent.setup({
    applyAccept: false,
    ...(vi.isFakeTimers() ? { advanceTimers: vi.advanceTimersByTime } : {}),
  })
  await user.upload(screen.getByLabelText('PDF files'), files)
  return user
}

describe('the library', () => {
  beforeEach(() => {
    GET.mockReset()
    POST.mockReset()
    uploadBook.mockReset()
    jobAnswers = []
    serve()
  })
  afterEach(() => vi.useRealTimers())

  it('shows what it holds and offers the whole library for Foundry', async () => {
    renderWithClient(<LibraryPanel status={status} />)
    const stats = screen.getByRole('region', { name: 'What the library holds' })
    expect(within(stats).getByText('Entries').nextElementSibling).toHaveTextContent('5')
    expect(within(stats).getByText('Books').nextElementSibling).toHaveTextContent('2')
    expect(within(stats).getByText('Passages').nextElementSibling).toHaveTextContent('24')
    expect(within(stats).getByText('Creature: 3')).toBeInTheDocument()
    const foundry = screen.getByRole('link', { name: 'Download all for Foundry' })
    expect(foundry).toHaveAttribute('href', '/api/v1/rag/foundry')
    expect(foundry).toHaveAttribute('download')
    expect(screen.getByText(/PDF files of up to 1536 MB each/)).toBeInTheDocument()
    // The server's list of books, which outlives the page.
    expect(await screen.findByText('New Grimoire.pdf')).toBeInTheDocument()
    expect(screen.getByText('42 entries added')).toBeInTheDocument()
    expect(screen.getByText('The PDF could not be opened.')).toBeInTheDocument()
  })

  it('says next to the Foundry download that only one export runs at a time', () => {
    renderWithClient(<LibraryPanel status={status} />)
    const foundry = screen.getByRole('link', { name: 'Download all for Foundry' })
    // A plain link: the browser downloads it, so a large export streams straight to disk.
    expect(foundry.tagName).toBe('A')
    expect(foundry.nextElementSibling).toHaveTextContent(
      'Packing a large library takes a while, and only one download runs at a time.',
    )
  })

  it('names the book an upload duplicates instead of calling it done', async () => {
    renderWithClient(<LibraryPanel status={status} />)
    const copy = (await screen.findByText('Example Bestiary Copy.pdf')).closest('li')!
    expect(within(copy).getByText('Duplicate')).toBeInTheDocument()
    expect(
      within(copy).getByText('Already in the library as “Example Bestiary”. No entries were added.'),
    ).toBeInTheDocument()
    expect(within(copy).queryByText('Done')).not.toBeInTheDocument()
    expect(within(copy).queryByText(/entries added/)).not.toBeInTheDocument()
    // The other books still say what they are.
    const added = screen.getByText('New Grimoire.pdf').closest('li')!
    expect(within(added).getByText('Done')).toBeInTheDocument()
  })

  it('refuses files it can tell aren’t taken, without asking the server', async () => {
    renderWithClient(<LibraryPanel status={{ ...status, maxUploadMb: 1 }} />)
    await choose(pdf('Huge.pdf', 2 * MIB), new File(['x'], 'notes.txt', { type: 'text/plain' }))
    expect(
      await screen.findByText('This file is larger than 1 MB, the most this server accepts.'),
    ).toBeInTheDocument()
    expect(screen.getByText('Only PDF files can be added.')).toBeInTheDocument()
    expect(POST).not.toHaveBeenCalled()
    expect(uploadBook).not.toHaveBeenCalled()
  })

  it('asks the server first and doesn’t send a refused book', async () => {
    POST.mockResolvedValue(fail(409, 'invalid_upload'))
    renderWithClient(<LibraryPanel status={status} />)
    await choose(pdf('Example Bestiary.pdf'))
    expect(
      await screen.findByText(
        'A book with this file name is already in the library. Rename the file to add it again.',
      ),
    ).toBeInTheDocument()
    expect(POST).toHaveBeenCalledWith('/api/v1/rag/books/check', {
      body: { name: 'Example Bestiary.pdf', size: 2048 },
    })
    expect(uploadBook).not.toHaveBeenCalled()
  })

  it('uploads with progress, then follows the job until the book is read', async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true })
    const upload = controlledUpload()
    jobAnswers = [jobQueued, { ...jobQueued, status: 'running' }, jobDone]
    renderWithClient(<LibraryPanel status={status} />)
    await choose(pdf('New Grimoire.pdf', 4096))

    const progress = await screen.findByRole('progressbar', { name: 'Upload of New Grimoire.pdf' })
    expect(uploadBook).toHaveBeenCalledWith(
      expect.objectContaining({ name: 'New Grimoire.pdf' }),
      expect.any(Function),
    )
    upload.progress(1024, 4096)
    expect(progress).toHaveAttribute('value', '1024')
    expect(progress).toHaveAttribute('max', '4096')
    expect(screen.getByText('Uploading: 25 %')).toBeInTheDocument()

    await upload.finish(jobQueued)
    const uploads = screen.getByRole('heading', { name: 'This visit’s uploads' }).parentElement!
    expect(await within(uploads).findByText('Waiting')).toBeInTheDocument()
    await act(() => vi.advanceTimersByTimeAsync(3_000))
    expect(await within(uploads).findByText('Reading')).toBeInTheDocument()
    await act(() => vi.advanceTimersByTimeAsync(3_000))
    expect(await within(uploads).findByText('Done')).toBeInTheDocument()
    expect(within(uploads).getByText('42 entries added')).toBeInTheDocument()
    expect(GET).toHaveBeenCalledWith('/api/v1/rag/jobs/{id}', { params: { path: { id: jobQueued.id } } })
  })

  it('aborts an upload, and sends files one after another', async () => {
    const first = controlledUpload()
    const second = controlledUpload()
    renderWithClient(<LibraryPanel status={status} />)
    const user = await choose(pdf('One.pdf'), pdf('Two.pdf'))

    await screen.findByRole('progressbar', { name: 'Upload of One.pdf' })
    // The second waits for the first.
    expect(uploadBook).toHaveBeenCalledTimes(1)
    const two = screen.getByText('Two.pdf').closest('li')!
    expect(within(two).getByText('Waiting')).toBeInTheDocument()

    const one = screen.getByText('One.pdf').closest('li')!
    await user.click(within(one).getByRole('button', { name: 'Abort' }))
    expect(first.abort).toHaveBeenCalled()
    expect(await within(one).findByText('Upload aborted.')).toBeInTheDocument()

    expect(await screen.findByRole('progressbar', { name: 'Upload of Two.pdf' })).toBeInTheDocument()
    expect(uploadBook).toHaveBeenCalledTimes(2)
    await second.finish(jobDone)
    expect(await within(two).findByText('Done')).toBeInTheDocument()
  })

  it('follows an upload that turns out to be a copy of a book in the library', async () => {
    const upload = controlledUpload()
    jobAnswers = [jobDuplicate]
    renderWithClient(<LibraryPanel status={status} />)
    await choose(pdf('Example Bestiary Copy.pdf'))
    await screen.findByRole('progressbar', { name: 'Upload of Example Bestiary Copy.pdf' })
    await upload.finish({ ...jobQueued, id: jobDuplicate.id, files: jobDuplicate.files })
    const uploads = screen.getByRole('heading', { name: 'This visit’s uploads' }).parentElement!
    const line = await within(uploads).findByRole('status')
    expect(
      await within(line).findByText('Already in the library as “Example Bestiary”. No entries were added.'),
    ).toBeInTheDocument()
    expect(within(line).queryByText('0 entries added')).not.toBeInTheDocument()
  })

  it('says why an upload failed', async () => {
    uploadBook.mockImplementationOnce(() => ({
      done: Promise.reject(new ApiRequestError(429, 'busy', 'busy')),
      abort: vi.fn(),
    }))
    renderWithClient(<LibraryPanel status={status} />)
    await choose(pdf('Queue.pdf'))
    expect(
      await screen.findByText(
        'The upload queue is full, or another book is being uploaded. Try again later.',
      ),
    ).toBeInTheDocument()
  })
})
