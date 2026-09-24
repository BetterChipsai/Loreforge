import createFetchClient from 'openapi-fetch'
import createClient from 'openapi-react-query'

import type { paths } from './schema.gen'

/**
 * Typed client generated from the server's OpenAPI document (`cargo xtask openapi`).
 * Requests are same-origin, so the session cookie is sent automatically.
 */
export const fetchClient = createFetchClient<paths>({ baseUrl: '' })

export const $api = createClient(fetchClient)
