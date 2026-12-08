import { queryOptions, useMutation, useQueryClient } from '@tanstack/react-query'

import { fetchClient, unwrap } from './client'
import { contentChanged } from './content'
import type { components } from './schema.gen'
import { useViewerScope, type ViewerScope } from './viewer'

/** The built-in assistant (ADR-149): the server's own chat, in the viewer's own view. */
export type ChatStatus = components['schemas']['ChatStatusView']
export type Conversation = components['schemas']['ConversationView']
export type ConversationDetail = components['schemas']['ConversationDetailView']
export type ChatMessage = components['schemas']['MessageView']
export type ChatStep = components['schemas']['StepView']
export type ConfirmView = components['schemas']['ConfirmView']
export type ChatEvent = components['schemas']['ChatEventView']

type Scoped = Pick<ViewerScope, 'key' | 'headers'>

/**
 * Every assistant query is keyed by the viewer it was fetched for, so one view's chats are never
 * shown in another (the server binds a conversation to the view it started under).
 */
export const assistantKeys = {
  all: (scope: Pick<ViewerScope, 'key'>) => ['v', scope.key, 'assistant'] as const,
  status: (scope: Pick<ViewerScope, 'key'>) => [...assistantKeys.all(scope), 'status'] as const,
  /** The Assistant module on Admin → Modules (DM only, ADR-155). */
  module: (scope: Pick<ViewerScope, 'key'>) => [...assistantKeys.all(scope), 'module'] as const,
  /** The model server as the module manager shows it (DM only, ADR-155). */
  installer: (scope: Pick<ViewerScope, 'key'>) => [...assistantKeys.all(scope), 'installer'] as const,
  installCheck: (scope: Pick<ViewerScope, 'key'>) => [...assistantKeys.all(scope), 'installCheck'] as const,
  conversations: (scope: Pick<ViewerScope, 'key'>) => [...assistantKeys.all(scope), 'conversations'] as const,
  conversation: (scope: Pick<ViewerScope, 'key'>, id: string) =>
    [...assistantKeys.all(scope), 'conversation', id] as const,
}

/** How often a conversation is read again while a turn runs that this tab isn't streaming. */
export const POLL_MS = 2000

/** Whether the assistant is set up. The sidebar's entry exists only when it is. */
export function chatStatusQuery(scope: Scoped) {
  return queryOptions({
    queryKey: assistantKeys.status(scope),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/chat/status', { headers: scope.headers })),
    staleTime: 60_000,
    retry: false,
  })
}

export function conversationsQuery(scope: Scoped) {
  return queryOptions({
    queryKey: assistantKeys.conversations(scope),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/chat/conversations', { headers: scope.headers })),
  })
}

/**
 * One conversation with its stored messages. While the server answers (`answering`) and this tab
 * isn't reading the live stream (`live`: a reload, a phone that woke up), it is read again every
 * couple of seconds, so the finished answer turns up.
 */
export function conversationQuery(scope: Scoped, id: string, live: boolean) {
  return queryOptions({
    queryKey: assistantKeys.conversation(scope, id),
    queryFn: () =>
      unwrap(
        fetchClient.GET('/api/v1/chat/conversations/{id}', {
          params: { path: { id } },
          headers: scope.headers,
        }),
      ),
    retry: false,
    refetchInterval: (query) => (query.state.data?.answering && !live ? POLL_MS : false),
  })
}

/** Asks the server to stop the running answer of a conversation; the partial answer is kept. */
export function stopTurn(scope: Scoped, id: string): Promise<void> {
  return unwrap(
    fetchClient.POST('/api/v1/chat/conversations/{id}/stop', {
      params: { path: { id } },
      headers: scope.headers,
    }),
  ).then(() => undefined)
}

/** A new, empty conversation, cached under the view that sent the request. */
export function useCreateConversation() {
  const queryClient = useQueryClient()
  const scope = useViewerScope()
  return useMutation({
    mutationFn: () => unwrap(fetchClient.POST('/api/v1/chat/conversations', { headers: scope.headers })),
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (_created, _variables, context) => {
      if (context)
        void queryClient.invalidateQueries({ queryKey: assistantKeys.conversations(context.sentAs) })
    },
  })
}

export function useDeleteConversation() {
  const queryClient = useQueryClient()
  const scope = useViewerScope()
  return useMutation({
    mutationFn: (id: string) =>
      unwrap(
        fetchClient.DELETE('/api/v1/chat/conversations/{id}', {
          params: { path: { id } },
          headers: scope.headers,
        }),
      ),
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (_result, id, context) => {
      if (!context) return
      queryClient.removeQueries({ queryKey: assistantKeys.conversation(context.sentAs, id) })
      void queryClient.invalidateQueries({ queryKey: assistantKeys.conversations(context.sentAs) })
    },
  })
}

/**
 * The DM's click on a confirm card (ADR-150): Confirm runs the stored change once, Decline drops
 * it. Both reply with the updated card, and both read the conversation again so the stored state
 * is what shows. A 409 (answered already, expired) is read the same way. A confirmed change can
 * touch any wiki content, so those queries are read again too.
 */
function useCardAction(action: 'confirm' | 'decline') {
  const queryClient = useQueryClient()
  const scope = useViewerScope()
  return useMutation({
    mutationFn: ({ conversationId, actionId }: { conversationId: string; actionId: string }) => {
      const params = { params: { path: { id: conversationId, actionId } }, headers: scope.headers }
      return unwrap(
        action === 'confirm'
          ? fetchClient.POST('/api/v1/chat/conversations/{id}/actions/{actionId}/confirm', params)
          : fetchClient.POST('/api/v1/chat/conversations/{id}/actions/{actionId}/decline', params),
      )
    },
    onMutate: () => ({ sentAs: scope }),
    onSettled: (_card, _error, variables, context) => {
      if (!context) return
      void queryClient.invalidateQueries({
        queryKey: assistantKeys.conversation(context.sentAs, variables.conversationId),
      })
      void queryClient.invalidateQueries({ queryKey: assistantKeys.conversations(context.sentAs) })
      if (action === 'confirm') contentChanged(queryClient)
    },
  })
}

export const useConfirmAction = () => useCardAction('confirm')
export const useDeclineAction = () => useCardAction('decline')
