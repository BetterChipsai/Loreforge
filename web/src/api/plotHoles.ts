import { queryOptions, useMutation, useQueryClient } from '@tanstack/react-query'

import { assistantKeys } from './assistant'
import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'
import type { ViewerScope } from './viewer'

/** The Plothole finder (ADR-162): checks a DM runs from the Assistant page, and what they found. */
export type PlotHoles = components['schemas']['PlotHolesView']
export type PlotHoleCheck = components['schemas']['PlotHoleCheckView']
export type PlotHoleCheckSummary = components['schemas']['PlotHoleCheckSummaryView']
export type PlotHole = components['schemas']['PlotHoleView']
export type PlotHoleKind = components['schemas']['PlotHoleKind']
export type PlotHoleScope = components['schemas']['PlotHoleScope']
export type StartPlotHoleCheckRequest = components['schemas']['StartPlotHoleCheckRequest']

type Scoped = Pick<ViewerScope, 'key' | 'headers'>

/** DM only, in the DM's own view; keyed under the viewer like the rest of the Assistant. */
export const plotHoleKeys = {
  all: (scope: Pick<ViewerScope, 'key'>) => [...assistantKeys.all(scope), 'plotHoles'] as const,
  overview: (scope: Pick<ViewerScope, 'key'>) => [...plotHoleKeys.all(scope), 'overview'] as const,
  check: (scope: Pick<ViewerScope, 'key'>, id: string) => [...plotHoleKeys.all(scope), 'check', id] as const,
}

/** How often a running check is read again: a page takes the model a while. */
export const PLOT_HOLES_POLL_MS = 3000

/** Whether a check can start, the one running, and the latest checks. */
export function plotHolesQuery(scope: Scoped) {
  return queryOptions({
    queryKey: plotHoleKeys.overview(scope),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/plot-holes', { headers: scope.headers })),
    refetchInterval: (query) => (query.state.data?.running ? PLOT_HOLES_POLL_MS : false),
  })
}

/** One check with what it found so far, read again while it runs. */
export function plotHoleCheckQuery(scope: Scoped, id: string) {
  return queryOptions({
    queryKey: plotHoleKeys.check(scope, id),
    queryFn: () =>
      unwrap(
        fetchClient.GET('/api/v1/plot-holes/checks/{id}', {
          params: { path: { id } },
          headers: scope.headers,
        }),
      ),
    retry: false,
    refetchInterval: (query) => (query.state.data?.check.status === 'running' ? PLOT_HOLES_POLL_MS : false),
  })
}

/** A write's reply goes to the view it was sent from, whatever the view is when it arrives. */
const sentFrom = (scope: Scoped) => () => ({ sentAs: { key: scope.key } })

function useRefresh() {
  const queryClient = useQueryClient()
  return {
    queryClient,
    overview: (sentAs: Pick<ViewerScope, 'key'>) =>
      void queryClient.invalidateQueries({ queryKey: plotHoleKeys.overview(sentAs) }),
  }
}

/** Starts a check; its reply is the running check, cached for the page that shows it. */
export function useStartPlotHoleCheck(scope: Scoped) {
  const { queryClient, overview } = useRefresh()
  return useMutation({
    mutationFn: (body: StartPlotHoleCheckRequest) =>
      unwrap(fetchClient.POST('/api/v1/plot-holes/checks', { body, headers: scope.headers })),
    onMutate: sentFrom(scope),
    onSuccess: (check, _body, context) => {
      if (!context) return
      queryClient.setQueryData(plotHoleKeys.check(context.sentAs, check.check.id), check)
      overview(context.sentAs)
    },
  })
}

/** Stops a running check and drops the page it is reading; the reply is the check as it is now. */
export function useStopPlotHoleCheck(scope: Scoped) {
  const { queryClient, overview } = useRefresh()
  return useMutation({
    mutationFn: (id: string) =>
      unwrap(
        fetchClient.POST('/api/v1/plot-holes/checks/{id}/stop', {
          params: { path: { id } },
          headers: scope.headers,
        }),
      ),
    onMutate: sentFrom(scope),
    onSuccess: (check, _id, context) => {
      if (!context) return
      queryClient.setQueryData(plotHoleKeys.check(context.sentAs, check.check.id), check)
      overview(context.sentAs)
    },
  })
}

export function useDeletePlotHoleCheck(scope: Scoped) {
  const { queryClient, overview } = useRefresh()
  return useMutation({
    mutationFn: (id: string) =>
      unwrap(
        fetchClient.DELETE('/api/v1/plot-holes/checks/{id}', {
          params: { path: { id } },
          headers: scope.headers,
        }),
      ),
    onMutate: sentFrom(scope),
    onSuccess: (_result, id, context) => {
      if (!context) return
      queryClient.removeQueries({ queryKey: plotHoleKeys.check(context.sentAs, id) })
      overview(context.sentAs)
    },
  })
}

/** Dismisses a plot hole, or brings it back, in the check it belongs to. */
export function useDismissPlotHole(scope: Scoped, checkId: string) {
  const { queryClient, overview } = useRefresh()
  return useMutation({
    mutationFn: ({ id, dismissed }: { id: string; dismissed: boolean }) =>
      unwrap(
        fetchClient.PUT('/api/v1/plot-holes/findings/{id}', {
          params: { path: { id } },
          body: { dismissed },
          headers: scope.headers,
        }),
      ),
    onMutate: sentFrom(scope),
    onSuccess: (hole, _variables, context) => {
      if (!context) return
      queryClient.setQueryData<PlotHoleCheck>(plotHoleKeys.check(context.sentAs, checkId), (current) => {
        if (!current) return current
        const plotHoles = current.plotHoles.map((item) => (item.id === hole.id ? hole : item))
        return {
          check: { ...current.check, open: plotHoles.filter((item) => !item.dismissed).length },
          plotHoles,
        }
      })
      overview(context.sentAs)
    },
  })
}
