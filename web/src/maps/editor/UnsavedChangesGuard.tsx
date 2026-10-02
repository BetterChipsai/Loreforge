import { useBlocker } from '@tanstack/react-router'
import { type ReactNode, useCallback, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { ConfirmDialog } from '@/components/ui/dialog'

import { EditorGuardContext, type UnsavedSource } from './unsaved'

/**
 * The map editor's unsaved-changes guard, as the page editor has: leaving it in the app first
 * sends whatever waits and waits for the answers; if something still isn't saved (a refused save,
 * a blank title), the DM decides. Closing or reloading the tab while anything is unsaved gets the
 * browser's own warning. Fields and write queues register with `useUnsaved`.
 */
export function UnsavedChangesGuard({ children }: { children: ReactNode }) {
  const { t } = useTranslation()
  const sources = useRef(new Set<UnsavedSource>())
  const register = useCallback((source: UnsavedSource) => {
    sources.current.add(source)
    return () => {
      sources.current.delete(source)
    }
  }, [])
  const anyUnsaved = useCallback(() => [...sources.current].some((source) => source.unsaved()), [])
  /** Sends everything that waits and waits for it: whether all of it is saved now. */
  const settle = useCallback(async () => {
    const all = [...sources.current]
    if (!all.some((source) => source.unsaved())) return true
    // Everything first, then the answers: a choice sent now joins a queue that is waited for. A
    // refused answer still counts as one; what it leaves unsaved is asked about below.
    for (const source of all) source.flush?.()
    await Promise.allSettled(all.map((source) => source.settled?.() ?? Promise.resolve()))
    return !anyUnsaved()
  }, [anyUnsaved])

  const shouldBlockFn = useCallback(async () => !(await settle()), [settle])
  const blocker = useBlocker({ shouldBlockFn, enableBeforeUnload: anyUnsaved, withResolver: true })

  // A way out that isn't a navigation, waiting for the DM's answer.
  const [leaving, setLeaving] = useState<{ go: () => void } | null>(null)
  const leave = useCallback(
    (go: () => void) => {
      void settle().then((saved) => (saved ? go() : setLeaving({ go })))
    },
    [settle],
  )
  const guard = useMemo(() => ({ register, leave }), [register, leave])

  return (
    <EditorGuardContext value={guard}>
      {children}
      <ConfirmDialog
        open={blocker.status === 'blocked' || leaving !== null}
        onOpenChange={(open) => {
          if (open) return
          setLeaving(null)
          blocker.reset?.()
        }}
        title={t('editor.leave.title')}
        description={t('editor.leave.body')}
        confirmLabel={t('editor.leave.leave')}
        onConfirm={() => {
          if (leaving) {
            setLeaving(null)
            leaving.go()
          } else blocker.proceed?.()
        }}
      />
    </EditorGuardContext>
  )
}
