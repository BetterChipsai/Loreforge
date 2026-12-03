import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { type FormEvent, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  type AgentExpiryDays,
  type AgentToken,
  type AgentToolSet,
  type AgentWriteScope,
  agentTokensQuery,
  createAgentToken,
  revokeAgentToken,
} from '@/api/agents'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { CopyField } from '@/components/ui/copy-field'
import { ConfirmDialog } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { brand } from '@/lib/brand'
import { connectionsOffered } from '@/lib/connectionsOffered'
import { useErrorMessage } from '@/lib/errors'
import { useDateTime } from '@/lib/format'
import { useFocusOnError } from '@/lib/useFocusOnError'

import { ScopePicker } from './ScopePicker'

const EXPIRIES: readonly AgentExpiryDays[] = [30, 90, 365]
const TOOL_SETS: readonly AgentToolSet[] = ['full', 'minimal']

/** The address of the MCP endpoint on this server. */
const mcpAddress = () => `${window.location.origin}/mcp`

/**
 * Account → AI agents (ADR-144): tokens that let an AI agent read the wiki as the signed-in user.
 * The secret exists only in the create mutation's result and is cleared when dismissed.
 */
export function AgentTokensSection({
  id,
  title,
  isDm = false,
}: {
  id: string
  title: string
  /** Only DMs can create tokens that write or publish. */
  isDm?: boolean
}) {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const list = useQuery(agentTokensQuery)
  const [name, setName] = useState('')
  const [expiresInDays, setExpiresInDays] = useState<AgentExpiryDays>(90)
  const [toolSet, setToolSet] = useState<AgentToolSet>('full')
  const [extraScopes, setExtraScopes] = useState<AgentWriteScope[]>([])
  const [revoking, setRevoking] = useState<AgentToken | null>(null)
  const opener = useRef<HTMLElement | null>(null)
  const listHeading = useRef<HTMLHeadingElement>(null)

  const create = useMutation({
    gcTime: 0, // the one-time secret must not outlive the component
    mutationFn: () =>
      createAgentToken({
        name,
        expiresInDays,
        toolSet,
        // Publishing includes writing, so the box for write is held on and locked with it.
        scopes: isDm ? ['read', ...extraScopes] : ['read'],
      }),
    onSuccess: () => setName(''),
    onSettled: () => queryClient.invalidateQueries({ queryKey: agentTokensQuery.queryKey }),
  })
  const revoke = useMutation({
    mutationFn: (token: AgentToken) => revokeAgentToken(token.id),
    onSuccess: () => {
      setRevoking(null)
      listHeading.current?.focus()
    },
    onSettled: () => queryClient.invalidateQueries({ queryKey: agentTokensQuery.queryKey }),
  })
  const createError = create.error ? toMessage(create.error) : undefined
  const formRef = useFocusOnError(create.error)
  const formatDate = useDateTime()

  const scopeShort = (token: AgentToken) =>
    token.scopes.includes('publish')
      ? t('account.agents.scopeShort.publish')
      : token.scopes.includes('write')
        ? t('account.agents.scopeShort.write')
        : t('account.agents.scopeShort.read')

  const revokeButton = (token: AgentToken) => (
    <Button
      size="sm"
      aria-label={
        token.kind === 'oauth'
          ? t('account.agents.revokeAppLabel', { name: token.name })
          : t('account.agents.revokeLabel', { name: token.name })
      }
      onClick={(event) => {
        opener.current = event.currentTarget
        revoke.reset()
        setRevoking(token)
      }}
    >
      {t('account.agents.revoke')}
    </Button>
  )

  const submit = (event: FormEvent) => {
    event.preventDefault()
    create.mutate()
  }

  const enabled = list.data?.enabled
  const all = list.data?.tokens ?? []
  const manual = all.filter((token) => token.kind !== 'oauth')
  const apps = all.filter((token) => token.kind === 'oauth')
  const address = mcpAddress()
  const created = create.data

  return (
    <section aria-labelledby={id} className="border-t border-line pt-6">
      <h2 id={id} className="font-serif text-xl font-semibold">
        {title}
      </h2>
      <div className="mt-4 flex flex-col gap-4">
        <p className="max-w-[68ch] text-sm text-muted">{t('account.agents.intro')}</p>
        {list.error ? <Alert tone="error">{toMessage(list.error).message}</Alert> : null}
        {enabled === false ? <Alert tone="info">{t('account.agents.disabled')}</Alert> : null}
        {enabled ? (
          <>
            <CopyField label={t('account.agents.address')} value={address} />
            {created ? (
              <div className="flex flex-col gap-3">
                <Alert tone="success">{t('account.agents.created')}</Alert>
                <CopyField label={t('account.agents.secret')} value={created.secret} />
                <p className="text-sm text-muted">{t('account.agents.example')}</p>
                <CopyField
                  label={t('account.agents.command')}
                  value={`claude mcp add --transport http ${brand.productName.toLowerCase()} ${address} --header "Authorization: Bearer ${created.secret}"`}
                />
                <div>
                  <Button onClick={() => create.reset()}>{t('account.agents.done')}</Button>
                </div>
              </div>
            ) : (
              <form ref={formRef} onSubmit={submit} className="flex flex-col gap-4" noValidate>
                {createError && createError.field !== 'name' ? (
                  <Alert tone="error">{createError.message}</Alert>
                ) : null}
                <Field
                  label={t('account.agents.name')}
                  hint={t('account.agents.nameHint')}
                  error={createError?.field === 'name' ? createError.message : undefined}
                >
                  <Input
                    name="name"
                    required
                    maxLength={60}
                    value={name}
                    onChange={(event) => setName(event.target.value)}
                  />
                </Field>
                <Field label={t('account.agents.expiry')}>
                  <select
                    name="expiresInDays"
                    className="h-10 rounded-sm border border-control-border bg-surface px-2 text-sm"
                    value={expiresInDays}
                    onChange={(event) => setExpiresInDays(Number(event.target.value) as AgentExpiryDays)}
                  >
                    {EXPIRIES.map((days) => (
                      <option key={days} value={days}>
                        {t(`account.agents.expiryOption.${days}`)}
                      </option>
                    ))}
                  </select>
                </Field>
                <fieldset className="flex flex-col gap-2">
                  <legend className="text-sm font-medium">{t('account.agents.toolSet')}</legend>
                  {TOOL_SETS.map((set) => (
                    <label key={set} className="flex items-start gap-2 text-sm">
                      <input
                        type="radio"
                        name="toolSet"
                        className="mt-1"
                        value={set}
                        checked={toolSet === set}
                        onChange={() => setToolSet(set)}
                      />
                      <span>{t(`account.agents.toolSetOption.${set}`)}</span>
                    </label>
                  ))}
                </fieldset>
                <ScopePicker
                  legend={t('account.agents.scopes')}
                  isDm={isDm}
                  value={extraScopes}
                  onChange={setExtraScopes}
                />
                <div>
                  <Button type="submit" variant="primary" disabled={create.isPending}>
                    {t('account.agents.submit')}
                  </Button>
                </div>
              </form>
            )}
          </>
        ) : null}

        <h3 ref={listHeading} tabIndex={-1} className="text-sm font-medium text-muted focus:outline-none">
          {t('account.agents.listTitle')}
        </h3>
        {manual.length === 0 ? (
          <p className="text-sm text-muted">{t('account.agents.empty')}</p>
        ) : (
          <ul className="divide-y divide-line border-y border-line">
            {manual.map((token) => (
              <li key={token.id} className="flex flex-wrap items-center justify-between gap-3 py-3">
                <div className="min-w-0">
                  <p className="font-medium break-words">{token.name}</p>
                  <p className="text-sm text-muted">
                    {t(`account.agents.toolSetShort.${token.toolSet}`)}
                    {' · '}
                    {scopeShort(token)}
                    {' · '}
                    {t('account.agents.createdOn', { date: formatDate(token.createdAt) })}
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
                {revokeButton(token)}
              </li>
            ))}
          </ul>
        )}

        <h3 className="text-sm font-medium text-muted">{t('account.agents.connectedTitle')}</h3>
        {apps.length > 0 || connectionsOffered() ? (
          <p className="max-w-[68ch] text-sm text-muted">{t('account.agents.connectedIntro', { address })}</p>
        ) : null}
        {apps.length === 0 ? (
          <p className="text-sm text-muted">{t('account.agents.connectedEmpty')}</p>
        ) : (
          <ul className="divide-y divide-line border-y border-line">
            {apps.map((app) => (
              <li key={app.id} className="flex flex-wrap items-center justify-between gap-3 py-3">
                <div className="min-w-0">
                  <p className="font-medium break-words">
                    <bdi>{app.name}</bdi>
                  </p>
                  <p className="text-sm text-muted">
                    {app.redirectHost ? (
                      <>
                        <bdi className="font-mono">{app.redirectHost}</bdi>
                        {' · '}
                      </>
                    ) : null}
                    {scopeShort(app)}
                    {' · '}
                    {app.expired
                      ? t('account.agents.expired')
                      : t('account.agents.accessEnds', { date: formatDate(app.expiresAt) })}
                    {' · '}
                    {app.lastUsedAt
                      ? t('account.agents.lastUsed', { date: formatDate(app.lastUsedAt) })
                      : t('account.agents.neverUsed')}
                  </p>
                </div>
                {revokeButton(app)}
              </li>
            ))}
          </ul>
        )}
      </div>
      <ConfirmDialog
        open={revoking !== null}
        onOpenChange={(open) => {
          if (!open) setRevoking(null)
        }}
        title={t('account.agents.revokeTitle', { name: revoking?.name ?? '' })}
        description={
          revoking?.kind === 'oauth' ? t('account.agents.revokeAppBody') : t('account.agents.revokeBody')
        }
        confirmLabel={t('account.agents.revoke')}
        pending={revoke.isPending}
        error={revoke.error ? toMessage(revoke.error).message : undefined}
        returnFocusTo={opener}
        onConfirm={() => revoking && revoke.mutate(revoking)}
      />
    </section>
  )
}
