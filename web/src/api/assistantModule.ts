import { queryOptions, useMutation, useQueryClient } from '@tanstack/react-query'

import { assistantKeys } from './assistant'
import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'
import { useViewerScope, type ViewerScope } from './viewer'

type Schemas = components['schemas']

/** The Assistant on Admin → Modules (ADR-155): the switch, the model server and the cloud model. */
export type AssistantModule = Schemas['AssistantModuleView']
export type AssistantLocal = Schemas['AssistantLocalView']
export type AssistantCloudSettings = Schemas['AssistantCloudView']
export type AssistantCloudState = Schemas['AssistantCloudState']
export type AssistantCloudTest = Schemas['AssistantCloudTestView']
export type AssistantCloudChanges = Schemas['SetAssistantCloudRequest']
export type LocalModelOption = Schemas['LocalModelOptionView']
export type AssistantLocalChoice = Schemas['SetAssistantLocalRequest']

type Scoped = Pick<ViewerScope, 'key'>

/** What the card shows. Read again when it is shown, as the model server may have come or gone. */
export const assistantModuleQuery = (scope: Scoped) =>
  queryOptions({
    queryKey: assistantKeys.module(scope),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/admin/modules/assistant')),
    staleTime: 0,
  })

/**
 * Keeps a reply about the module under the scope its request was sent as, and reads what depends
 * on it again: the chat's status (the sidebar link, the chat page) and the module itself.
 */
function useApplyAssistantModule() {
  const queryClient = useQueryClient()
  return (scope: Scoped, module: AssistantModule | undefined) => {
    if (module) queryClient.setQueryData(assistantKeys.module(scope), module)
    void queryClient.invalidateQueries({ queryKey: assistantKeys.status(scope) })
    void queryClient.invalidateQueries({ queryKey: assistantKeys.module(scope) })
  }
}

/** Switches the Assistant on or off for everyone. */
export function useSetAssistantModule() {
  const scope = useViewerScope()
  const apply = useApplyAssistantModule()
  return useMutation({
    mutationFn: (enabled: boolean) =>
      unwrap(fetchClient.PUT('/api/v1/admin/modules/assistant', { body: { enabled } })),
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (data, _enabled, context) => apply(context?.sentAs ?? scope, data),
    onError: (_error, _enabled, context) => apply(context?.sentAs ?? scope, undefined),
  })
}

/**
 * Picks the model on a server of your own and where that server runs: this server's own
 * (`remoteUrl: null`) or another computer (ADR-161).
 */
export function useSetAssistantLocal() {
  const scope = useViewerScope()
  const apply = useApplyAssistantModule()
  return useMutation({
    mutationFn: (body: AssistantLocalChoice) =>
      unwrap(fetchClient.PUT('/api/v1/admin/modules/assistant/local', { body })),
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (data, _body, context) => apply(context?.sentAs ?? scope, data),
    onError: (_error, _body, context) => apply(context?.sentAs ?? scope, undefined),
  })
}

/**
 * Changes the cloud model. The API key is in the request only: the mutation is dropped as soon as
 * it settles, so the key is not kept in the query cache, and the reply never carries it.
 */
export function useSetAssistantCloud() {
  const scope = useViewerScope()
  const apply = useApplyAssistantModule()
  return useMutation({
    mutationFn: (body: AssistantCloudChanges) =>
      unwrap(fetchClient.PUT('/api/v1/admin/modules/assistant/cloud', { body })),
    gcTime: 0,
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (data, _body, context) => apply(context?.sentAs ?? scope, data),
    onError: (_error, _body, context) => apply(context?.sentAs ?? scope, undefined),
  })
}

/** Removes the stored API key. This also turns the cloud model off. */
export function useDeleteAssistantKey() {
  const scope = useViewerScope()
  const apply = useApplyAssistantModule()
  return useMutation({
    mutationFn: () => unwrap(fetchClient.DELETE('/api/v1/admin/modules/assistant/cloud/key')),
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (data, _none, context) => apply(context?.sentAs ?? scope, data),
    onError: (_error, _none, context) => apply(context?.sentAs ?? scope, undefined),
  })
}

/** Asks the Claude API whether the stored key and the chosen model are accepted. No tokens are spent. */
export function useTestAssistantCloud() {
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => unwrap(fetchClient.POST('/api/v1/admin/modules/assistant/cloud/test')),
    onMutate: () => ({ sentAs: scope }),
    onSettled: (_data, _error, _none, context) => {
      void queryClient.invalidateQueries({ queryKey: assistantKeys.module(context?.sentAs ?? scope) })
    },
  })
}
