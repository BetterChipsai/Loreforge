import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { jobQueued } from '../testing'
import { ApiRequestError } from './client'
import { UploadAborted, uploadBook } from './upload'

/** Just enough of XMLHttpRequest to drive an upload by hand. */
class FakeXhr {
  static last: FakeXhr | undefined
  method = ''
  url = ''
  headers: Record<string, string> = {}
  body: unknown
  status = 0
  statusText = ''
  responseText = ''
  upload: {
    onprogress: ((event: { loaded: number; total: number; lengthComputable: boolean }) => void) | null
  } = { onprogress: null }
  onload: (() => void) | null = null
  onerror: (() => void) | null = null
  onabort: (() => void) | null = null

  constructor() {
    FakeXhr.last = this
  }
  open(method: string, url: string) {
    this.method = method
    this.url = url
  }
  setRequestHeader(name: string, value: string) {
    this.headers[name] = value
  }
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

const file = new File(['%PDF-1.7\n'], 'New Grimoire.pdf', { type: 'application/pdf' })

describe('uploading a book', () => {
  beforeEach(() => vi.stubGlobal('XMLHttpRequest', FakeXhr))
  afterEach(() => vi.unstubAllGlobals())

  it('posts the raw PDF with its name and reports progress', async () => {
    const onProgress = vi.fn()
    const upload = uploadBook(file, onProgress)
    const xhr = FakeXhr.last!
    expect(xhr.method).toBe('POST')
    expect(xhr.url).toBe('/api/v1/rag/books?name=New%20Grimoire.pdf')
    expect(xhr.headers).toEqual({ 'Content-Type': 'application/pdf' })
    expect(xhr.body).toBe(file)

    xhr.upload.onprogress?.({ loaded: 4, total: 9, lengthComputable: true })
    xhr.upload.onprogress?.({ loaded: 6, total: 0, lengthComputable: false })
    expect(onProgress.mock.calls).toEqual([
      [4, 9],
      [6, file.size],
    ])
    xhr.answer(202, jobQueued)
    await expect(upload.done).resolves.toEqual(jobQueued)
  })

  it('turns the server’s refusal into an API error', async () => {
    const upload = uploadBook(file, vi.fn())
    FakeXhr.last!.answer(409, { error: { code: 'invalid_upload', message: 'A book with this name exists.' } })
    const error: unknown = await upload.done.catch((caught: unknown) => caught)
    expect(error).toBeInstanceOf(ApiRequestError)
    expect(error).toMatchObject({ status: 409, code: 'invalid_upload' })
  })

  it('tells an abort from a failure', async () => {
    const aborted = uploadBook(file, vi.fn())
    aborted.abort()
    await expect(aborted.done).rejects.toBeInstanceOf(UploadAborted)

    const broken = uploadBook(file, vi.fn())
    FakeXhr.last!.onerror?.()
    await expect(broken.done).rejects.toMatchObject({ status: 0, code: 'network' })
  })
})
