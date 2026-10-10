import { ApiRequestError, type RagJob, uploadUrl } from './client'

/** The upload was aborted (by the DM). */
export class UploadAborted extends Error {
  constructor() {
    super('The upload was aborted.')
    this.name = 'UploadAborted'
  }
}

export interface UploadHandle {
  /** The job reading the book, once the server has stored it. */
  done: Promise<RagJob>
  abort: () => void
}

interface Envelope {
  error: { code: string; message: string; field?: string | null }
}

function isEnvelope(value: unknown): value is Envelope {
  if (typeof value !== 'object' || value === null || !('error' in value)) return false
  const error: unknown = value.error
  return typeof error === 'object' && error !== null && 'code' in error && typeof error.code === 'string'
}

function parse(text: string): unknown {
  try {
    return JSON.parse(text)
  } catch {
    return undefined
  }
}

/**
 * Uploads a book: the raw PDF as the body, so the server can stream it on to the service.
 * XMLHttpRequest rather than fetch, because only it reports upload progress. Same-origin: the
 * session cookie goes along, the browser sets `Origin` and the `Content-Length`.
 */
export function uploadBook(file: File, onProgress: (loaded: number, total: number) => void): UploadHandle {
  const xhr = new XMLHttpRequest()
  const done = new Promise<RagJob>((resolve, reject) => {
    xhr.open('POST', uploadUrl(file.name))
    xhr.setRequestHeader('Content-Type', 'application/pdf')
    xhr.upload.onprogress = (event) =>
      onProgress(event.loaded, event.lengthComputable ? event.total : file.size)
    xhr.onload = () => {
      const body = parse(xhr.responseText)
      if (xhr.status >= 200 && xhr.status < 300 && body !== undefined) {
        resolve(body as RagJob)
      } else if (isEnvelope(body)) {
        reject(new ApiRequestError(xhr.status, body.error.code, body.error.message, body.error.field))
      } else {
        reject(new ApiRequestError(xhr.status, 'unknown', xhr.statusText))
      }
    }
    xhr.onerror = () => reject(new ApiRequestError(0, 'network', 'The server could not be reached.'))
    xhr.onabort = () => reject(new UploadAborted())
    xhr.send(file)
  })
  return { done, abort: () => xhr.abort() }
}
