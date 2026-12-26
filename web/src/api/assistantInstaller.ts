import { queryOptions, useMutation, useQueryClient } from '@tanstack/react-query'

import { assistantKeys } from './assistant'
import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'
import { useViewerScope, type ViewerScope } from './viewer'

type Schemas = components['schemas']

/**
 * What the module manager shows of a module's install: the Assistant's model server here (ADR-155,
 * ADR-158), a module that comes with the releases in `listedModules.ts` (ADR-163).
 */
export type ModuleInstaller = Schemas['ModuleInstallerView']
export type ModuleInstallJob = Schemas['ModuleInstallJobView']
export type ModuleInstallCheck = Schemas['ModulePreflightView']
export type ModuleComponent = Schemas['ModuleComponentView']

type Scoped = Pick<ViewerScope, 'key'>

/** Whether the module manager is installing, updating or removing the module. */
export function installerWorking(installer: ModuleInstaller | null | undefined): boolean {
  return (
    installer?.job?.state === 'running' ||
    installer?.state === 'installing' ||
    installer?.state === 'updating' ||
    installer?.state === 'uninstalling'
  )
}

/** How often the installer is asked again: every 2 s while a job runs, 5 s while the service starts. */
export function installerInterval(installer: ModuleInstaller | undefined): number | false {
  if (installerWorking(installer)) return 2_000
  if (installer?.state === 'starting') return 5_000
  return false
}

/** What the module manager shows of the Assistant's model server, with its row settled (ADR-155). */
export const assistantInstallerQuery = (scope: Scoped) =>
  queryOptions({
    queryKey: assistantKeys.installer(scope),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/admin/modules/assistant/installer')),
    refetchInterval: (query) => installerInterval(query.state.data),
  })

/** What an install of the model server needs, and what it would take over. Asked each time it is shown. */
export const assistantInstallCheckQuery = (scope: Scoped) =>
  queryOptions({
    queryKey: assistantKeys.installCheck(scope),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/admin/modules/assistant/install-check')),
    staleTime: 0,
    gcTime: 0,
  })

/**
 * Keeps the reply of a job that started under the scope its request was sent as, and reads again
 * what the job changes: the Assistant's status and card, and (the model server is shared) what
 * Sourcebooks shows of it. The installer itself is not read again: the reply is its newest state.
 */
function useApplyInstaller() {
  const queryClient = useQueryClient()
  return (scope: Scoped, installer: ModuleInstaller) => {
    queryClient.setQueryData(assistantKeys.installer(scope), installer)
    void queryClient.invalidateQueries({
      queryKey: assistantKeys.all(scope),
      predicate: (entry) => entry.queryKey[3] !== 'installer',
    })
    // The Sourcebooks module (an optional build) keeps its queries under `['v', scope, 'rag']`.
    void queryClient.invalidateQueries({ queryKey: ['v', scope.key, 'rag'] })
  }
}

/** Starts installing the model server; the reply is the installer with the first progress. */
export function useInstallAssistant() {
  const scope = useViewerScope()
  const apply = useApplyInstaller()
  return useMutation({
    mutationFn: () => unwrap(fetchClient.POST('/api/v1/admin/modules/assistant/install')),
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (data, _none, context) => apply(context?.sentAs ?? scope, data),
  })
}

/** Starts removing the Assistant's marker; the downloaded models go only when asked and when nothing else uses them. */
export function useUninstallAssistant() {
  const scope = useViewerScope()
  const apply = useApplyInstaller()
  return useMutation({
    mutationFn: (choices: { deleteModels: boolean }) =>
      unwrap(fetchClient.POST('/api/v1/admin/modules/assistant/uninstall', { body: choices })),
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (data, _choices, context) => apply(context?.sentAs ?? scope, data),
  })
}
