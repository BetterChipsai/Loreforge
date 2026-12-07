import { queryOptions } from '@tanstack/react-query'

import { ApiRequestError, unwrap } from '@/api/client'
import type { ViewerScope } from '@/api/viewer'

import { ragFetch } from './fetch'
import type { components } from './schema.gen'

export { ApiRequestError, unwrap }

type Schemas = components['schemas']
export type RagModule = Schemas['RagModuleView']
export type RagStatus = Schemas['RagStatusView']
export type RagLookup = Schemas['RagLookupView']
export type RagEntity = Schemas['RagEntityView']
export type RagEntitySummary = Schemas['RagEntitySummary']
export type RagCandidate = Schemas['RagCandidate']
export type RagTurn = Schemas['RagTurnView']
export type RagSource = Schemas['RagSource']
export type RagSuggestion = Schemas['RagSuggestion']
export type RagRoll = Schemas['RagRoll']
export type RagRollOutcome = Schemas['RagRollOutcome']
export type RagRollRow = Schemas['RagRollRow']
export type RagJob = Schemas['RagJobView']
export type RagInstaller = Schemas['RagInstallerView']
export type RagInstallJob = Schemas['RagInstallJobView']
export type RagInstallCheck = Schemas['RagPreflightView']

const API = '/api/v1/rag'

/**
 * Query keys live under the viewer scope like every other query (`['v', viewer, …]`), so signing
 * out or switching accounts drops them with the rest of the cache.
 */
export const ragKeys = {
  all: (scope: ViewerScope) => ['v', scope.key, 'rag'] as const,
  module: (scope: ViewerScope) => ['v', scope.key, 'rag', 'module'] as const,
  installCheck: (scope: ViewerScope) => ['v', scope.key, 'rag', 'module', 'check'] as const,
  status: (scope: ViewerScope) => ['v', scope.key, 'rag', 'status'] as const,
  lookup: (scope: ViewerScope, q: string) => ['v', scope.key, 'rag', 'lookup', q] as const,
  entity: (scope: ViewerScope, id: string) => ['v', scope.key, 'rag', 'entity', id] as const,
  /** The Assistant's model server as the module manager shows it (ADR-155). */
  assistantInstaller: (scope: ViewerScope) => ['v', scope.key, 'rag', 'assistant', 'installer'] as const,
  assistantInstallCheck: (scope: ViewerScope) => ['v', scope.key, 'rag', 'assistant', 'check'] as const,
  jobs: (scope: ViewerScope) => ['v', scope.key, 'rag', 'jobs'] as const,
  job: (scope: ViewerScope, id: string) => ['v', scope.key, 'rag', 'job', id] as const,
}

/** Whether the module manager is installing or removing Sourcebooks. */
export function installerWorking(installer: RagInstaller | null | undefined): boolean {
  return (
    installer?.job?.state === 'running' ||
    installer?.state === 'installing' ||
    installer?.state === 'uninstalling'
  )
}

/** How often the module is asked again: every 2 s while it is installed or removed. */
function moduleInterval(module: RagModule | undefined): number | false {
  if (installerWorking(module?.installer)) return 2_000
  if (module?.installer?.state === 'starting') return 5_000
  return false
}

/**
 * Whether Sourcebooks is switched on (Admin → Modules, ADR-147) and, where the server has the module
 * manager, what it shows of the install (ADR-153).
 */
export const ragModuleQuery = (scope: ViewerScope) =>
  queryOptions({
    queryKey: ragKeys.module(scope),
    queryFn: () => unwrap(ragFetch.GET('/api/v1/admin/modules/sourcebooks')),
    refetchInterval: (query) => moduleInterval(query.state.data),
  })

/** Switches Sourcebooks on or off; the reply is the module as it is now. */
export const setRagModule = (enabled: boolean) =>
  unwrap(ragFetch.PUT('/api/v1/admin/modules/sourcebooks', { body: { enabled } }))

/** What an install needs (space, GPU) and what it would take over. Asked each time it is shown. */
export const ragInstallCheckQuery = (scope: ViewerScope) =>
  queryOptions({
    queryKey: ragKeys.installCheck(scope),
    queryFn: () => unwrap(ragFetch.GET('/api/v1/admin/modules/sourcebooks/install-check')),
    staleTime: 0,
    gcTime: 0,
  })

/** Starts installing Sourcebooks; the reply is the module with the install's first progress. */
export const installRagModule = () => unwrap(ragFetch.POST('/api/v1/admin/modules/sourcebooks/install'))

export interface UninstallChoices {
  deleteLibrary: boolean
  deleteModels: boolean
}

/** Starts removing Sourcebooks, deleting only what was chosen. */
export const uninstallRagModule = (choices: UninstallChoices) =>
  unwrap(ragFetch.POST('/api/v1/admin/modules/sourcebooks/uninstall', { body: choices }))

/** How often the Assistant's installer is asked again: every 2 s while a job runs, 5 s while it starts. */
function assistantInterval(installer: RagInstaller | undefined): number | false {
  if (installerWorking(installer)) return 2_000
  if (installer?.state === 'starting') return 5_000
  return false
}

/** What the module manager shows of the Assistant's model server, with its row settled (ADR-155). */
export const assistantInstallerQuery = (scope: ViewerScope) =>
  queryOptions({
    queryKey: ragKeys.assistantInstaller(scope),
    queryFn: () => unwrap(ragFetch.GET('/api/v1/admin/modules/assistant/installer')),
    refetchInterval: (query) => assistantInterval(query.state.data),
  })

/** What an install of the Assistant's model server needs, and what it would take over. Asked each time it is shown. */
export const assistantInstallCheckQuery = (scope: ViewerScope) =>
  queryOptions({
    queryKey: ragKeys.assistantInstallCheck(scope),
    queryFn: () => unwrap(ragFetch.GET('/api/v1/admin/modules/assistant/install-check')),
    staleTime: 0,
    gcTime: 0,
  })

/** Starts installing the Assistant's model server; the reply is the installer with the first progress. */
export const installAssistant = () => unwrap(ragFetch.POST('/api/v1/admin/modules/assistant/install'))

/** Starts removing the Assistant's marker; the downloaded models go only when asked and when nothing else uses them. */
export const uninstallAssistant = (choices: { deleteModels: boolean }) =>
  unwrap(ragFetch.POST('/api/v1/admin/modules/assistant/uninstall', { body: choices }))

/** How often the status is asked again: often while something is changing, otherwise not. */
function statusInterval(status: RagStatus | undefined): number | false {
  if (!status?.configured) return false
  if (!status.reachable) return 15_000
  if (!status.ready || status.ingest.running || status.ingest.queued > 0) return 5_000
  return false
}

export const ragStatusQuery = (scope: ViewerScope) =>
  queryOptions({
    queryKey: ragKeys.status(scope),
    queryFn: () => unwrap(ragFetch.GET('/api/v1/rag/status')),
    refetchInterval: (query) => statusInterval(query.state.data),
  })

/** Lookups never use the language model and give the same answer for the same library. */
export const ragLookupQuery = (scope: ViewerScope, q: string) =>
  queryOptions({
    queryKey: ragKeys.lookup(scope, q),
    queryFn: () => unwrap(ragFetch.GET('/api/v1/rag/lookup', { params: { query: { q } } })),
    staleTime: 5 * 60_000,
  })

export const ragEntityQuery = (scope: ViewerScope, id: string) =>
  queryOptions({
    queryKey: ragKeys.entity(scope, id),
    queryFn: () => unwrap(ragFetch.GET('/api/v1/rag/entities/{id}', { params: { path: { id } } })),
    staleTime: 5 * 60_000,
  })

const active = (job: RagJob) => job.status === 'queued' || job.status === 'running'

/** The latest uploads, newest first; asked again every 3 s while one is still being read. */
export const ragJobsQuery = (scope: ViewerScope) =>
  queryOptions({
    queryKey: ragKeys.jobs(scope),
    queryFn: () => unwrap(ragFetch.GET('/api/v1/rag/jobs')),
    refetchInterval: (query) => (query.state.data?.some(active) ? 3_000 : false),
  })

/** One upload, polled every 3 s until it is done or failed. */
export const ragJobQuery = (scope: ViewerScope, id: string) =>
  queryOptions({
    queryKey: ragKeys.job(scope, id),
    queryFn: () => unwrap(ragFetch.GET('/api/v1/rag/jobs/{id}', { params: { path: { id } } })),
    refetchInterval: (query) => {
      const job = query.state.data
      return query.state.status !== 'error' && (!job || active(job)) ? 3_000 : false
    },
  })

/** One chat turn. Can take minutes (the language model), so the caller can cancel it. */
export function sendRagMessage(
  conversation: string,
  message: string,
  signal?: AbortSignal,
): Promise<RagTurn> {
  return unwrap(
    ragFetch.POST('/api/v1/rag/conversations/{id}/messages', {
      params: { path: { id: conversation } },
      body: { message },
      ...(signal ? { signal } : {}),
    }),
  )
}

/** Forgets a conversation's history on the server. */
export async function forgetRagConversation(conversation: string): Promise<void> {
  await unwrap(ragFetch.DELETE('/api/v1/rag/conversations/{id}', { params: { path: { id: conversation } } }))
}

/** Asks whether a book would be taken now, before sending the whole file. */
export async function checkRagUpload(name: string, size: number): Promise<void> {
  await unwrap(ragFetch.POST('/api/v1/rag/books/check', { body: { name, size } }))
}

/** Where the browser uploads a book (`uploadBook` sends it, to report progress). */
export function uploadUrl(name: string): string {
  return `${API}/books?name=${encodeURIComponent(name)}`
}

/** A whole page of a book: what a citation in an answer points at. */
export function bookPageUrl(bookId: string, page: number): string {
  return `${API}/books/${encodeURIComponent(bookId)}/source?page=${page}`
}

/** An entity as printed: its region of its first page, or one of its pages whole. */
export function entitySourceUrl(id: string, page?: number | null): string {
  const url = `${API}/entities/${encodeURIComponent(id)}/source`
  return page ? `${url}?page=${page}` : url
}

/** An entity as a Foundry VTT document (a download). */
export function foundryEntityUrl(id: string): string {
  return `${API}/entities/${encodeURIComponent(id)}/foundry`
}

/** The whole library for Foundry VTT (a download; one at a time). */
export const FOUNDRY_LIBRARY_URL = `${API}/foundry`
