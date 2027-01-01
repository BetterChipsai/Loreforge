import { queryOptions, useMutation, useQueryClient } from '@tanstack/react-query'

import { installerInterval, type ModuleInstaller } from './assistantInstaller'
import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'
import { useViewerScope, type ViewerScope } from './viewer'

type Schemas = components['schemas']

/** The modules that come with the releases (DM only, ADR-163): one set of calls for all, by key. */
export type ModuleCheck = Schemas['ModuleCheckView']
export type ModuleProblem = Schemas['ModuleProblem']
export type UninstallChoices = Schemas['UninstallModuleRequest']

type Scoped = Pick<ViewerScope, 'key'>

const listedModulesKeys = {
  all: (scope: Scoped) => ['v', scope.key, 'listedModules'] as const,
  list: (scope: Scoped) => [...listedModulesKeys.all(scope), 'list'] as const,
  installer: (scope: Scoped, key: string) => [...listedModulesKeys.all(scope), 'installer', key] as const,
}

/** The keys of the modules this Loreforge has pages for. They change only with its version. */
export const listedModulesQuery = (scope: Scoped) =>
  queryOptions({
    queryKey: listedModulesKeys.list(scope),
    queryFn: () => unwrap(fetchClient.GET('/api/v1/admin/modules')),
    staleTime: 60_000,
  })

/** What the module manager shows of one module, with its versions. */
export const listedInstallerQuery = (scope: Scoped, key: string) =>
  queryOptions({
    queryKey: listedModulesKeys.installer(scope, key),
    queryFn: () =>
      unwrap(fetchClient.GET('/api/v1/admin/modules/{key}/installer', { params: { path: { key } } })),
    refetchInterval: (query) => installerInterval(query.state.data),
  })

/**
 * The check before an install or update. It is a POST a DM starts, never a query: Loreforge may
 * download its version's module list from GitHub for it, and only when asked. The installer is read
 * again afterwards, because the manager may know a newer version now.
 */
export function useCheckModule(key: string) {
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: () =>
      unwrap(fetchClient.POST('/api/v1/admin/modules/{key}/install-check', { params: { path: { key } } })),
    onMutate: () => ({ sentAs: scope }),
    onSettled: (_data, _error, _none, context) =>
      queryClient.invalidateQueries({
        queryKey: listedModulesKeys.installer(context?.sentAs ?? scope, key),
      }),
  })
}

/**
 * Keeps the reply of a job that started under the scope its request was sent as. An answer still on
 * its way (from the check, say) is older than the job: arriving later, it would hide it.
 */
function useApply(key: string) {
  const queryClient = useQueryClient()
  return async (scope: Scoped, installer: ModuleInstaller) => {
    const queryKey = listedModulesKeys.installer(scope, key)
    await queryClient.cancelQueries({ queryKey })
    queryClient.setQueryData(queryKey, installer)
  }
}

/** Starts an install (also of an installed module, to repair it) or an update. */
export function useApplyModuleVersion(key: string) {
  const scope = useViewerScope()
  const apply = useApply(key)
  return useMutation({
    mutationFn: (action: 'install' | 'update') => {
      const init = { params: { path: { key } } }
      return unwrap(
        action === 'install'
          ? fetchClient.POST('/api/v1/admin/modules/{key}/install', init)
          : fetchClient.POST('/api/v1/admin/modules/{key}/update', init),
      )
    },
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (data, _action, context) => apply(context.sentAs, data),
  })
}

/** Starts an uninstall. The module's data and models go only when asked. */
export function useUninstallModule(key: string) {
  const scope = useViewerScope()
  const apply = useApply(key)
  return useMutation({
    mutationFn: (body: UninstallChoices) =>
      unwrap(fetchClient.POST('/api/v1/admin/modules/{key}/uninstall', { params: { path: { key } }, body })),
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (data, _choices, context) => apply(context.sentAs, data),
  })
}
