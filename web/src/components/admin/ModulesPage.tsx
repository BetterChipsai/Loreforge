import { RagModuleCard, ragEnabled } from '@rag-module'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  type AdminAgentToken,
  agentAccessQuery,
  agentTokensQuery,
  revokeAnyAgentToken,
  setAgentAccess,
} from '@/api/agents'
import { listedModulesQuery } from '@/api/listedModules'
import { SPEECH_MODULE } from '@/api/transcripts'
import { useViewerScope } from '@/api/viewer'
import { AssistantCard } from '@/components/admin/AssistantCard'
import { ListedModuleCard } from '@/components/admin/ListedModuleCard'
import { ModuleCard, ModuleSwitch } from '@/components/admin/ModuleCard'
import { RecorderCard } from '@/components/recorder/RecorderCard'
import { SuggestionsCard } from '@/components/suggestions/SuggestionsCard'
import { SpeechCard } from '@/components/transcripts/SpeechCard'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { useErrorMessage } from '@/lib/errors'
import { useDateTime } from '@/lib/format'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

/** The modules with a card of their own, which installs them too. Every other one gets a plain card. */
const OWN_CARD = ['assistant', 'sourcebooks', SPEECH_MODULE]

/** Admin → Modules (ADR-144): one card for each optional capability of this wiki. */
export function ModulesPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('admin.modules.title'))
  const scope = useViewerScope()
  const listed = useQuery({ ...listedModulesQuery(scope), enabled: scope.isDm })

  return (
    <div className="flex max-w-3xl flex-col gap-6">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('admin.modules.title')}</h1>
      <p className="max-w-[68ch] text-muted">{t('admin.modules.intro')}</p>
      <ul className="flex flex-col gap-6">
        <li>
          <AgentAccessCard />
        </li>
        <li>
          <AssistantCard />
        </li>
        <li>
          <SuggestionsCard />
        </li>
        <li>
          <RecorderCard />
        </li>
        {ragEnabled ? (
          <li>
            <RagModuleCard />
          </li>
        ) : null}
        {listed.data?.modules.includes(SPEECH_MODULE) ? (
          <li>
            <SpeechCard />
          </li>
        ) : null}
        {/* No release has another module yet: a development module shows under its key. */}
        {(listed.data?.modules ?? [])
          .filter((key) => !OWN_CARD.includes(key))
          .map((key) => (
            <li key={key}>
              <ListedModuleCard moduleKey={key} name={key} />
            </li>
          ))}
      </ul>
    </div>
  )
}

function AgentAccessCard() {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const formatDate = useDateTime()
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
      <ModuleSwitch
        label={t('admin.modules.agents.switch')}
        stateLabel={enabled ? t('admin.modules.agents.on') : t('admin.modules.agents.off')}
        hint={t('admin.modules.agents.hint')}
        checked={enabled}
        disabled={!access.data || toggle.isPending}
        onToggle={() => toggle.mutate(!enabled)}
      />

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
