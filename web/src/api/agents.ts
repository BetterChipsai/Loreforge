import { queryOptions } from '@tanstack/react-query'

import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'

export type AgentToken = components['schemas']['AgentTokenView']
export type AdminAgentToken = components['schemas']['AdminAgentTokenView']
export type AgentToolSet = components['schemas']['AgentToolSet']
export type CreatedAgentToken = components['schemas']['CreatedAgentTokenView']
export type AgentExpiryDays = 30 | 90 | 365
/** A scope a DM may ask for in addition to `read`, which every token has. */
export type AgentWriteScope = 'write' | 'publish'

/** The signed-in user's own tokens and the access switch. Account data: no viewer scope in the key. */
export const agentTokensQuery = queryOptions({
  queryKey: ['account', 'agent-tokens'],
  queryFn: () => unwrap(fetchClient.GET('/api/v1/account/agent-tokens')),
})

/** The switch and every account's tokens (DM only). */
export const agentAccessQuery = queryOptions({
  queryKey: ['admin', 'agent-access'],
  queryFn: () => unwrap(fetchClient.GET('/api/v1/admin/agent-access')),
})

/**
 * Creates a token. The secret is only in the mutation result: callers must not put it in the query
 * cache or any storage, and reset the mutation when the user is done with it.
 */
export const createAgentToken = (body: {
  name: string
  expiresInDays: AgentExpiryDays
  toolSet: AgentToolSet
  scopes: components['schemas']['AgentScope'][]
}) => unwrap(fetchClient.POST('/api/v1/account/agent-tokens', { body }))

export const revokeAgentToken = (id: string) =>
  unwrap(fetchClient.DELETE('/api/v1/account/agent-tokens/{id}', { params: { path: { id } } }))

export const setAgentAccess = (enabled: boolean) =>
  unwrap(fetchClient.PUT('/api/v1/admin/agent-access', { body: { enabled } }))

export const revokeAnyAgentToken = (id: string) =>
  unwrap(fetchClient.DELETE('/api/v1/admin/agent-tokens/{id}', { params: { path: { id } } }))
