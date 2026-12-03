import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { Trans, useTranslation } from 'react-i18next'

import { type AgentWriteScope, agentTokensQuery } from '@/api/agents'
import { ApiRequestError } from '@/api/client'
import { type ConsentRejected, type ConsentReady, consentPreviewQuery, decideConsent } from '@/api/oauth'
import { ScopePicker } from '@/components/account/ScopePicker'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { brand } from '@/lib/brand'
import { useErrorMessage } from '@/lib/errors'
import { goToClient, isClientRedirect } from '@/lib/externalNavigation'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

/**
 * The consent screen of an app connection (ADR-151). `query` is the raw query string of the
 * address; the server validates it, this screen only shows the verdict. Nothing here navigates
 * until the person presses a button, and only to the URL the server returns.
 */
export function ConsentView({ query }: { query: string }) {
  const { t } = useTranslation()
  const toMessage = useErrorMessage()
  const preview = useQuery(consentPreviewQuery(query))
  const ready = preview.data?.status === 'ready' ? preview.data : null
  useDocumentTitle(
    ready ? t('oauth.titleText', { name: ready.clientName, product: brand.productName }) : t('oauth.heading'),
  )

  if (preview.isPending) {
    return (
      <>
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('oauth.heading')}</h1>
        <p className="mt-4 text-muted">{t('oauth.loading')}</p>
      </>
    )
  }

  if (preview.error) {
    const error = preview.error
    const invalid = error instanceof ApiRequestError && error.code === 'oauth_request_invalid'
    const off =
      error instanceof ApiRequestError &&
      (error.code === 'agent_access_disabled' || error.code === 'oauth_unavailable')
    return (
      <>
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('oauth.heading')}</h1>
        <Alert tone={off ? 'info' : 'error'} className="mt-6">
          {invalid ? (
            <>
              <p className="font-medium">{t('oauth.invalid.title')}</p>
              <p className="mt-1">{t('oauth.invalid.body')}</p>
            </>
          ) : (
            toMessage(error).message
          )}
        </Alert>
      </>
    )
  }

  const data = preview.data
  if (data?.status === 'rejected') return <Rejected rejected={data} />
  if (!ready) return null
  return <Ready query={query} ready={ready} />
}

const REJECTIONS = [
  'invalid_request',
  'unsupported_response_type',
  'invalid_scope',
  'invalid_target',
] as const

function Rejected({ rejected }: { rejected: ConsentRejected }) {
  const { t } = useTranslation()
  const code = REJECTIONS.find((known) => known === rejected.error) ?? 'invalid_request'
  return (
    <>
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('oauth.heading')}</h1>
      <Alert tone="error" className="mt-6">
        <p className="font-medium">{t('oauth.rejected.title')}</p>
        <p className="mt-1">{t(`oauth.rejected.${code}`)}</p>
      </Alert>
      <p className="mt-6 text-sm text-muted">
        <bdi>{rejected.clientName}</bdi>
      </p>
      <div className="mt-4">
        {/* Never automatic: the person decides to go back to the app. */}
        <Button onClick={() => goToClient(rejected.redirectUrl)}>
          {t('oauth.returnTo', { host: rejected.redirectHost })}
        </Button>
      </div>
    </>
  )
}

function Ready({ query, ready }: { query: string; ready: ConsentReady }) {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const isDm = ready.allowedScopes.includes('write')
  const [extra, setExtra] = useState<AgentWriteScope[]>([])
  const [decided, setDecided] = useState<'approve' | 'deny' | null>(null)

  const decide = useMutation({
    gcTime: 0,
    mutationFn: (decision: 'approve' | 'deny') =>
      decideConsent({
        query,
        decision,
        scopes:
          decision === 'approve' && isDm
            ? ['read', ...(extra.includes('publish') ? (['write', 'publish'] as const) : extra)]
            : ['read'],
      }),
    onSuccess: (result, decision) => {
      if (decision === 'approve') void queryClient.invalidateQueries({ queryKey: agentTokensQuery.queryKey })
      goToClient(result.redirectUrl)
    },
  })
  const busy = decide.isPending || decide.isSuccess
  const error = decide.error ? toMessage(decide.error) : undefined
  const returnUrl = decide.data?.redirectUrl

  const press = (decision: 'approve' | 'deny') => {
    if (busy) return
    setDecided(decision)
    decide.mutate(decision)
  }

  return (
    <>
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">
        <Trans
          t={t}
          i18nKey="oauth.title"
          components={{ app: <bdi>{ready.clientName}</bdi>, product: <>{brand.productName}</> }}
        />
      </h1>

      <section
        aria-label={t('oauth.destination')}
        className="mt-6 rounded-sm border border-line-strong bg-surface p-4"
      >
        <p className="text-sm text-muted">{t('oauth.destination')}</p>
        <p className="mt-1 font-mono text-xl font-semibold break-all">
          <bdi>{ready.redirectHost}</bdi>
        </p>
        <p className="mt-1 text-xs break-all text-muted">
          <bdi>{ready.redirectUri}</bdi>
        </p>
        {ready.redirectIsLoopback ? <p className="mt-2 text-sm">{t('oauth.loopback')}</p> : null}
      </section>

      <Alert tone="info" className="mt-4">
        {t('oauth.unverified', { product: brand.productName })}
      </Alert>

      <p className="mt-4 text-sm">
        {t('oauth.signedInAs', {
          name: ready.signedInAs.displayName,
          role: t(`oauth.role.${ready.signedInAs.role}`),
        })}
      </p>

      <div className="mt-4">
        <ScopePicker
          legend={t('oauth.scopes')}
          isDm={isDm}
          value={extra}
          onChange={setExtra}
          requested={ready.requestedScopes}
          hint={t('oauth.scopesHint')}
        />
        {!isDm && ready.requestedScopes.some((scope) => scope !== 'read') ? (
          <p className="mt-2 text-sm text-muted">{t('oauth.playerReadOnly')}</p>
        ) : null}
      </div>

      <p className="mt-4 text-sm text-muted">{t('oauth.expiry', { days: ready.grantDays })}</p>

      {error ? (
        <Alert tone="error" className="mt-4">
          {error.message}
        </Alert>
      ) : null}

      <div className="mt-6 flex flex-wrap gap-3">
        <Button variant="primary" disabled={busy} onClick={() => press('approve')}>
          {t('oauth.approve')}
        </Button>
        <Button disabled={busy} onClick={() => press('deny')}>
          {t('oauth.deny')}
        </Button>
      </div>

      {decide.isSuccess && returnUrl ? (
        <p role="status" className="mt-4 text-sm text-muted">
          {t('oauth.returning', { host: ready.redirectHost })}{' '}
          {isClientRedirect(returnUrl) ? (
            <a href={returnUrl} rel="noreferrer noopener" className="underline">
              {t(decided === 'deny' ? 'oauth.returnLinkDeny' : 'oauth.returnLink')}
            </a>
          ) : null}
        </p>
      ) : null}
    </>
  )
}
