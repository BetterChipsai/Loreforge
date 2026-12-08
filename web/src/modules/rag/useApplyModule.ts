import { useQueryClient } from '@tanstack/react-query'

import { assistantKeys } from '@/api/assistant'
import type { ViewerScope } from '@/api/viewer'

import { type RagModule, ragKeys } from './api/client'

/**
 * Keeps a reply about the module (the switch, or an install or uninstall that started) under the
 * scope its request was sent as, and drops what the module showed before, and what the Assistant
 * showed of the model server they share.
 */
export function useApplyModule(): (scope: ViewerScope, module: RagModule) => void {
  const queryClient = useQueryClient()
  return (scope, module) => {
    queryClient.setQueryData(ragKeys.module(scope), module)
    void queryClient.invalidateQueries({
      queryKey: ragKeys.all(scope),
      predicate: (query) => query.queryKey[3] !== 'module',
    })
    // The model server is shared with the Assistant, whose card and status read it again.
    void queryClient.invalidateQueries({ queryKey: assistantKeys.status(scope) })
    void queryClient.invalidateQueries({ queryKey: assistantKeys.module(scope) })
    void queryClient.invalidateQueries({ queryKey: assistantKeys.installer(scope) })
  }
}
