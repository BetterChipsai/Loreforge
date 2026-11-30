import createFetchClient from 'openapi-fetch'

import { versionWatch } from '@/app/versionWatch'

import type { paths } from './schema.gen'

/**
 * The typed client for the Sourcebooks routes, generated with the module compiled in
 * (`cargo xtask openapi`). Like the base client it is same-origin: the session cookie goes along
 * and the browser adds the `Origin` header the server's CSRF check expects. It never sends
 * `X-View-As`: the module is the DM's own and answers 403 to anyone else.
 */
export const ragFetch = createFetchClient<paths>({ baseUrl: '' })

// Its answers also tell when the server was updated (ADR-141), as the base client's do.
ragFetch.use(versionWatch.middleware)
