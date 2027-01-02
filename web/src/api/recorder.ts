import { queryOptions, useMutation, useQueryClient } from '@tanstack/react-query'

import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'
import { useViewerScope, type ViewerScope } from './viewer'

type Schemas = components['schemas']

/** The Discord recorder (ADR-165): its card on Admin → Modules, and the recordings. DM only. */
export type RecorderModule = Schemas['RecorderModuleView']
export type RecorderServer = Schemas['RecorderServerView']
export type Recordings = Schemas['RecordingsView']
export type LiveRecording = Schemas['LiveRecordingView']
export type Recording = Schemas['RecordingView']
export type RecordingTrack = Schemas['RecordingTrackView']

type Keyed = Pick<ViewerScope, 'key'>

export const recorderKeys = {
  all: (scope: Keyed) => ['v', scope.key, 'recorder'] as const,
  module: (scope: Keyed) => [...recorderKeys.all(scope), 'module'] as const,
  recordings: (scope: Keyed) => [...recorderKeys.all(scope), 'recordings'] as const,
}

/** How often the card and the page look again: the bot is used on Discord, not here. */
export const RECORDER_POLL_MS = 3000
const RECORDINGS_POLL_MS = 15_000

/** What the card shows. The sidebar's link reads it too, so only the card asks for it again. */
export const recorderModuleQuery = (scope: Keyed) =>
  queryOptions({
    queryKey: recorderKeys.module(scope),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/admin/modules/discord-recorder')),
  })

/** The recordings and the one that runs, read often while one does. */
export const recordingsQuery = (scope: Keyed) =>
  queryOptions({
    queryKey: recorderKeys.recordings(scope),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/recordings')),
    refetchInterval: (query) =>
      query.state.data?.live ? RECORDER_POLL_MS : query.state.data?.enabled ? RECORDINGS_POLL_MS : false,
  })

/** One person's sound, for a player or a download. Only ever used in a DM's own view. */
export const trackUrl = (recording: string, track: string) =>
  `/api/v1/recordings/${recording}/tracks/${track}`

/** All of a recording's files in one ZIP file. */
export const archiveUrl = (recording: string) => `/api/v1/recordings/${recording}/archive`

/**
 * Saves a token or switches the recorder. The token is in the request only: the mutation is dropped
 * as soon as it settles, so the query cache never keeps it, and no reply carries it.
 */
export function useSetRecorder() {
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (body: Schemas['SetRecorderRequest']) =>
      unwrap(fetchClient.PUT('/api/v1/admin/modules/discord-recorder', { body })),
    gcTime: 0,
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (view, _body, context) =>
      queryClient.setQueryData(recorderKeys.module(context?.sentAs ?? scope), view),
    onSettled: (_view, _error, _body, context) =>
      queryClient.invalidateQueries({ queryKey: recorderKeys.all(context?.sentAs ?? scope) }),
  })
}

/** Deletes the token from the server, which switches the recorder off. */
export function useRemoveRecorderToken() {
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => unwrap(fetchClient.DELETE('/api/v1/admin/modules/discord-recorder/token')),
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (view, _none, context) =>
      queryClient.setQueryData(recorderKeys.module(context?.sentAs ?? scope), view),
    onSettled: (_view, _error, _none, context) =>
      queryClient.invalidateQueries({ queryKey: recorderKeys.all(context?.sentAs ?? scope) }),
  })
}

/** Lets the bot be added to servers for the next hour. */
export function useInviteRecorder() {
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => unwrap(fetchClient.POST('/api/v1/admin/modules/discord-recorder/invitation')),
    onMutate: () => ({ sentAs: scope }),
    onSettled: (_reply, _error, _none, context) =>
      queryClient.invalidateQueries({ queryKey: recorderKeys.module(context?.sentAs ?? scope) }),
  })
}

/** Takes the bot off a server. Until Discord confirms it, the card still shows the server. */
export function useLeaveServer() {
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (server: string) =>
      unwrap(
        fetchClient.DELETE('/api/v1/admin/modules/discord-recorder/servers/{server}', {
          params: { path: { server } },
        }),
      ),
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (_reply, server, context) =>
      queryClient.setQueryData<RecorderModule>(
        recorderKeys.module(context?.sentAs ?? scope),
        (module) => module && { ...module, servers: module.servers.filter(({ id }) => id !== server) },
      ),
  })
}

/** Ends the recording that runs, like /stop on Discord. */
export function useStopRecording() {
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () => unwrap(fetchClient.POST('/api/v1/recordings/stop')),
    onMutate: () => ({ sentAs: scope }),
    onSettled: (_reply, _error, _none, context) =>
      queryClient.invalidateQueries({ queryKey: recorderKeys.all(context?.sentAs ?? scope) }),
  })
}

export function useDeleteRecording() {
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: (id: string) =>
      unwrap(fetchClient.DELETE('/api/v1/recordings/{id}', { params: { path: { id } } })),
    onMutate: () => ({ sentAs: scope }),
    onSettled: (_reply, _error, _id, context) =>
      queryClient.invalidateQueries({ queryKey: recorderKeys.all(context?.sentAs ?? scope) }),
  })
}
