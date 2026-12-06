import { queryOptions } from '@tanstack/react-query'

import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'

export type ConsentPreview = components['schemas']['OAuthConsentPreview']
export type ConsentReady = components['schemas']['OAuthConsentReady']
export type ConsentRejected = components['schemas']['OAuthConsentRejected']
export type ConsentScope = components['schemas']['AgentScope']

/**
 * Checks an authorization request without side effects. Nothing is cached: the request is the
 * address of this one visit. These calls never carry `X-View-As`; consent is the real user's.
 */
export const consentPreviewQuery = (query: string) =>
  queryOptions({
    queryKey: ['oauth', 'consent', query],
    queryFn: () => unwrap(fetchClient.POST('/api/v1/oauth/consent/preview', { body: { query } })),
    gcTime: 0,
    staleTime: Infinity,
    retry: false,
    refetchOnWindowFocus: false,
  })

export const decideConsent = (body: {
  query: string
  decision: 'approve' | 'deny'
  scopes: ConsentScope[]
}) => unwrap(fetchClient.POST('/api/v1/oauth/consent/decision', { body }))
