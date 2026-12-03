import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { type ReactNode, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  type AdminAgentToken,
  agentAccessQuery,
  agentTokensQuery,
  revokeAnyAgentToken,
  setAgentAccess,
} from '@/api/agents'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { cn } from '@/lib/cn'
import { useErrorMessage } from '@/lib/errors'
import { useDateTime } from '@/lib/format'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

/** Admin → Modules (ADR-144): one card for each optional capability of this wiki. */
export function ModulesPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('admin.modules.title'))

  return (
    <div className="flex max-w-3xl flex-col gap-6">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('admin.modules.title')}</h1>
      <p className="max-w-[68ch] text-muted">{t('admin.modules.intro')}</p>
      <ul className="flex flex-col gap-6">
        <li>
          <AgentAccessCard />
        </li>
      </ul>
    </div>
  )
}

function ModuleCard({ title, children }: { title: string; children: ReactNode }) {
  const id = useId()
  return (
    <section aria-labelledby={id} className="flex flex-col gap-4 rounded-md border border-line p-4">
      <h2 id={id} className="font-serif text-xl font-semibold">
        {title}
      </h2>
      {children}
    </section>
  )
}

function AgentAccessCard() {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const formatDate = useDateTime()
  const switchId = useId()
  const hintId = useId()
  const access = useQuery({ ...agentAccessQuery, enabled: scope.isDm })
  const [revoking, setRevoking] = useState<AdminAgentToken | null>(null)
  const opener = useRef<HTMLElement | null>(null)
  const listHeading = useRef<HTMLHeadingElement>(null)

  const refresh = () =>
    Promise.all([
      queryClient.invalidateQueries({ queryKey: agentAccessQuery.queryKey }),
      queryClient.invalidateQueries({ queryKey: agentTokensQuery.queryKey }),
    ])
  const toggle = useMutation({ mutationFn: setAgentAccess, onSettled: refresh })
  const revoke = useMutation({
    mutationFn: (token: AdminAgentToken) => revokeAnyAgentToken(token.id),
    onSuccess: () => {
      setRevoking(null)
      listHeading.current?.focus()
    },
    onSettled: refresh,
  })

  const enabled = access.data?.enabled ?? false
  const tokens = access.data?.tokens ?? []

  return (
    <ModuleCard title={t('admin.modules.agents.title')}>
      {access.error ? <Alert tone="error">{toMessage(access.error).message}</Alert> : null}
      {toggle.error ? <Alert tone="error">{toMessage(toggle.error).message}</Alert> : null}
      <div className="flex items-start gap-3">
        <button
          id={switchId}
          type="button"
          role="switch"
          aria-checked={enabled}
          aria-describedby={hintId}
          aria-label={t('admin.modules.agents.switch')}
          disabled={!access.data || toggle.isPending}
          onClick={() => toggle.mutate(!enabled)}
          className={cn(
            'relative mt-0.5 inline-flex h-6 w-11 shrink-0 items-center rounded-full border border-control-border transition-colors disabled:opacity-50',
            enabled ? 'bg-ink' : 'bg-surface',
          )}
        >
          <span
            aria-hidden
            className={cn(
              'inline-block size-4 rounded-full transition-transform',
              enabled ? 'translate-x-6 bg-on-ink' : 'translate-x-1 bg-muted',
            )}
          />
        </button>
        <div className="min-w-0">
          <label htmlFor={switchId} className="text-sm font-medium">
            {t('admin.modules.agents.switch')}
            <span className="ml-2 font-normal text-muted">
              {enabled ? t('admin.modules.agents.on') : t('admin.modules.agents.off')}
            </span>
          </label>
          <p id={hintId} className="mt-1 max-w-[68ch] text-sm text-muted">
            {t('admin.modules.agents.hint')}
          </p>
        </div>
      </div>

      <h3 ref={listHeading} tabIndex={-1} className="text-sm font-medium text-muted focus:outline-none">
        {t('admin.modules.agents.tokens')}
      </h3>
      {tokens.length === 0 ? (
        <p className="text-sm text-muted">{t('admin.modules.agents.empty')}</p>
      ) : (
        <ul className="divide-y divide-line border-y border-line">
          {tokens.map((token) => (
            <li key={token.id} className="flex flex-wrap items-center justify-between gap-3 py-3">
              <div className="min-w-0">
                <p className="font-medium break-words">
                  <bdi>{token.name}</bdi>
                  {token.kind === 'oauth' ? (
                    <span className="ml-2 rounded-sm border border-line-strong px-1.5 py-0.5 text-xs font-normal text-muted">
                      {t('admin.modules.agents.connectedApp')}
                    </span>
                  ) : null}
                </p>
                <p className="text-sm text-muted">
                  {token.kind === 'oauth' && token.redirectHost ? (
                    <>
                      <bdi className="font-mono">{token.redirectHost}</bdi>
                      {' · '}
                    </>
                  ) : null}
                  {t('admin.modules.agents.owner', {
                    name: token.owner.displayName,
                    username: token.owner.username,
                  })}
                  {' · '}
                  {t(`account.agents.toolSetShort.${token.toolSet}`)}
                  {' · '}
                  {token.expired
                    ? t('account.agents.expired')
                    : t('account.agents.expiresOn', { date: formatDate(token.expiresAt) })}
                  {' · '}
                  {token.lastUsedAt
                    ? t('account.agents.lastUsed', { date: formatDate(token.lastUsedAt) })
                    : t('account.agents.neverUsed')}
                </p>
              </div>
              <Button
                size="sm"
                aria-label={t('admin.modules.agents.revokeLabel', {
                  name: token.name,
                  owner: token.owner.displayName,
                })}
                onClick={(event) => {
                  opener.current = event.currentTarget
                  revoke.reset()
                  setRevoking(token)
                }}
              >
                {t('account.agents.revoke')}
              </Button>
            </li>
          ))}
        </ul>
      )}
      <ConfirmDialog
        open={revoking !== null}
        onOpenChange={(open) => {
          if (!open) setRevoking(null)
        }}
        title={t('admin.modules.agents.revokeTitle', { name: revoking?.name ?? '' })}
        description={t('admin.modules.agents.revokeBody', { owner: revoking?.owner.displayName ?? '' })}
        confirmLabel={t('account.agents.revoke')}
        pending={revoke.isPending}
        error={revoke.error ? toMessage(revoke.error).message : undefined}
        returnFocusTo={opener}
        onConfirm={() => revoking && revoke.mutate(revoking)}
      />
    </ModuleCard>
  )
}
