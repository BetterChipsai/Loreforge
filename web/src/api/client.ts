import createFetchClient from 'openapi-fetch'
import createClient from 'openapi-react-query'

import { versionWatch } from '@/app/versionWatch'

import type { components, paths } from './schema.gen'

/**
 * Typed client generated from the server's OpenAPI document (`cargo xtask openapi`).
 * Requests are same-origin, so the session cookie is sent automatically, and the browser adds the
 * `Origin` header the server's CSRF check expects.
 */
export const fetchClient = createFetchClient<paths>({ baseUrl: '' })

// Once an answer comes from another version of the server than the one that served this page, the
// app asks to reload (ADR-141).
fetchClient.use(versionWatch.middleware)

export const $api = createClient(fetchClient)

export type ErrorEnvelope = components['schemas']['ErrorEnvelope']

/** An API error, carrying the server's stable `code` (used to pick a localized message). */
export class ApiRequestError extends Error {
  readonly status: number
  readonly code: string
  readonly field: string | undefined
  /** `Retry-After` in seconds, when the server sent one (a rate limit, say). */
  readonly retryAfter: number | undefined

  constructor(status: number, code: string, message: string, field?: string | null, retryAfter?: number) {
    super(message)
    this.name = 'ApiRequestError'
    this.status = status
    this.code = code
    this.field = field ?? undefined
    this.retryAfter = retryAfter
  }
}

export function isEnvelope(value: unknown): value is ErrorEnvelope {
  return (
    typeof value === 'object' &&
    value !== null &&
    'error' in value &&
    typeof (value as ErrorEnvelope).error?.code === 'string'
  )
}

/** The `Retry-After` header in whole seconds; the server always sends seconds, never a date. */
function retryAfter(response: Response): number | undefined {
  // Test doubles of a response may come without headers.
  const value = response.headers?.get('Retry-After')?.trim()
  return value && /^\d+$/.test(value) ? Number(value) : undefined
}

/** Returns the response data, or throws an `ApiRequestError` for any error response. */
export async function unwrap<T>(
  request: Promise<{ data?: T; error?: unknown; response: Response }>,
): Promise<T> {
  let result: { data?: T; error?: unknown; response: Response }
  try {
    result = await request
  } catch {
    throw new ApiRequestError(0, 'network', 'The server could not be reached.')
  }
  const { data, error, response } = result
  if (response.ok) return data as T
  if (isEnvelope(error)) {
    throw new ApiRequestError(
      response.status,
      error.error.code,
      error.error.message,
      error.error.field,
      retryAfter(response),
    )
  }
  throw new ApiRequestError(response.status, 'unknown', response.statusText)
}
