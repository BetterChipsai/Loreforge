import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Check, Copy, ExternalLink } from 'lucide-react'
import { type FormEvent, useRef, useState } from 'react'
import { Trans, useTranslation } from 'react-i18next'

import {
  RECORDER_POLL_MS,
  type RecorderModule,
  type RecorderServer,
  recorderModuleQuery,
  useInviteRecorder,
  useLeaveServer,
  useRemoveRecorderToken,
  useSetRecorder,
} from '@/api/recorder'
import { useViewerScope } from '@/api/viewer'
import { ModuleCard, ModuleSwitch } from '@/components/admin/ModuleCard'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { CopyField } from '@/components/ui/copy-field'
import { ConfirmDialog } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { useErrorMessage } from '@/lib/errors'
import { useDateTime } from '@/lib/format'

/** Where a DM makes the bot. */
const PORTAL = 'https://discord.com/developers/applications'

/**
 * Admin → Modules: the Discord recorder (ADR-165). First the three steps to a bot of one's own,
 * then its switch, its servers and the button that invites it to one.
 */
export function RecorderCard() {
  const { t } = useTranslation('recorder')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const status = useQuery({
    ...recorderModuleQuery(scope),
    enabled: scope.isDm,
    // What happens to the bot happens on Discord, in another tab.
    refetchInterval: (query) => (query.state.data?.enabled ? RECORDER_POLL_MS : false),
  })
  const module = status.data

  return (
    <ModuleCard title={t('module.title')}>
      <p className="max-w-[68ch] text-sm">{t('module.intro')}</p>
      <Alert tone="warning">{t('module.consent')}</Alert>
      {status.error ? <Alert tone="error">{toMessage(status.error).message}</Alert> : null}
      {module ? <SetUp module={module} /> : null}
    </ModuleCard>
  )
}

function SetUp({ module }: { module: RecorderModule }) {
  const { t } = useTranslation('recorder')
  const toMessage = useErrorMessage()
  const save = useSetRecorder()
  // No token yet, or one that can't be read: it is the first thing to do.
  const needsToken = module.tokenHint === undefined
  return (
    <>
      {module.state === 'token_unreadable' ? (
        <Alert tone="error">{t('module.state.token_unreadable')}</Alert>
      ) : null}
      {needsToken ? (
        <Steps />
      ) : (
        <>
          {save.error ? <Alert tone="error">{toMessage(save.error).message}</Alert> : null}
          <ModuleSwitch
            label={t('module.switch')}
            stateLabel={module.enabled ? t('module.on') : t('module.off')}
            hint={t('module.hint')}
            checked={module.enabled}
            disabled={save.isPending}
            onToggle={() => save.mutate({ enabled: !module.enabled })}
          />
          <State module={module} />
          {module.bot && module.state !== 'token_refused' ? (
            <Servers module={module} bot={module.bot} />
          ) : null}
          <SavedToken hint={module.tokenHint ?? ''} />
        </>
      )}
    </>
  )
}

/** How a DM gets a bot and its token. */
function Steps() {
  const { t } = useTranslation('recorder')
  const title = <h3 className="text-sm font-medium">{t('module.setup.title')}</h3>
  // The server takes no token over plain http, so say so before somebody makes a bot for nothing.
  if (globalThis.isSecureContext === false) {
    return (
      <div className="flex flex-col gap-3">
        {title}
        <Alert>{t('module.setup.insecure')}</Alert>
      </div>
    )
  }
  return (
    <div className="flex flex-col gap-3">
      {title}
      <ol className="flex max-w-[68ch] list-decimal flex-col gap-2 pl-5 text-sm">
        <li>
          <Trans
            t={t}
            i18nKey="module.setup.create"
            components={{
              portal: (
                <a
                  href={PORTAL}
                  target="_blank"
                  rel="noopener noreferrer"
                  className="underline underline-offset-2"
                >
                  {t('module.setup.portal')}
                </a>
              ),
            }}
          />
        </li>
        <li>{t('module.setup.token')}</li>
        <li>{t('module.setup.paste')}</li>
      </ol>
      <TokenForm />
    </div>
  )
}

/**
 * The token goes to the server once and is gone from the form afterwards, whether that worked or
 * not. No answer carries it back.
 */
function TokenForm({ onCancel, onSaved }: { onCancel?: () => void; onSaved?: () => void }) {
  const { t } = useTranslation('recorder')
  const toMessage = useErrorMessage()
  const save = useSetRecorder()
  const [token, setToken] = useState('')

  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (token.trim() === '') return
    save.mutate({ token: token.trim() }, { onSuccess: () => onSaved?.(), onSettled: () => setToken('') })
  }

  return (
    <form className="flex flex-col gap-2" onSubmit={submit}>
      <Field
        label={t('module.token.label')}
        hint={t('module.token.hint')}
        error={save.error ? toMessage(save.error).message : undefined}
      >
        <Input
          type="password"
          autoComplete="off"
          spellCheck={false}
          value={token}
          onChange={(event) => setToken(event.target.value)}
        />
      </Field>
      <div className="flex flex-wrap items-center gap-2">
        <Button type="submit" variant="primary" disabled={save.isPending || token.trim() === ''}>
          {save.isPending ? t('module.token.saving') : t('module.token.save')}
        </Button>
        {onCancel ? <Button onClick={onCancel}>{t('module.token.cancel')}</Button> : null}
      </div>
    </form>
  )
}

/** What the bot is doing, and what is wrong with it. */
function State({ module }: { module: RecorderModule }) {
  const { t } = useTranslation('recorder')
  const { state, bot, lastFailure } = module
  return (
    <>
      {state === 'connecting' ? (
        <p role="status" className="text-sm text-muted">
          {t('module.state.connecting')}
        </p>
      ) : null}
      {state === 'online' && bot ? (
        <p role="status" className="text-sm">
          {t('module.state.online')} <bdi className="font-medium">{bot.name}</bdi>
        </p>
      ) : null}
      {state === 'unreachable' || state === 'token_refused' || state === 'refused' ? (
        <Alert tone="error">{t(`module.state.${state}`)}</Alert>
      ) : null}
      {bot?.needsCodeGrant ? <Alert tone="error">{t('module.codeGrant')}</Alert> : null}
      {lastFailure ? <Alert tone="error">{t(`module.failure.${lastFailure}`)}</Alert> : null}
      {module.hasRecordings || module.servers.length > 0 ? (
        <div className="flex flex-col gap-2">
          {module.enabled ? <p className="max-w-[68ch] text-sm">{t('module.use')}</p> : null}
          <p className="text-sm">
            <Link to="/recordings" className="underline underline-offset-2">
              {t('module.recordings')}
            </Link>
          </p>
        </div>
      ) : null}
    </>
  )
}

/** Where the bot is, and the way to get it onto a server. */
function Servers({ module, bot }: { module: RecorderModule; bot: NonNullable<RecorderModule['bot']> }) {
  const { t, i18n } = useTranslation('recorder')
  const toMessage = useErrorMessage()
  const formatDate = useDateTime()
  const invite = useInviteRecorder()
  const leave = useLeaveServer()
  const [leaving, setLeaving] = useState<RecorderServer | null>(null)
  const [copied, setCopied] = useState(false)
  const [showLink, setShowLink] = useState(false)
  const opener = useRef<HTMLElement | null>(null)
  const heading = useRef<HTMLHeadingElement>(null)
  const time = new Intl.DateTimeFormat(i18n.resolvedLanguage ?? 'en', { timeStyle: 'short' })

  const copy = async () => {
    invite.mutate()
    try {
      await navigator.clipboard.writeText(bot.inviteUrl)
      setCopied(true)
      window.setTimeout(() => setCopied(false), 2000)
    } catch {
      // Clipboard access can be denied: then the link can be copied by hand.
      setShowLink(true)
    }
  }

  return (
    <div className="flex flex-col gap-3 border-t border-line pt-4">
      <h3 ref={heading} tabIndex={-1} className="text-sm font-medium focus:outline-none">
        {t('module.servers.title')}
      </h3>
      {module.turnedAway ? (
        <Alert>
          <p>
            {t('module.servers.turnedAway', {
              time: formatDate(new Date(module.turnedAway.at).toISOString()),
            })}{' '}
            <bdi className="font-medium">{module.turnedAway.name}</bdi>
          </p>
          <p>{t('module.servers.turnedAwayHint')}</p>
        </Alert>
      ) : null}
      {module.servers.length === 0 ? (
        <p className="text-sm text-muted">{t('module.servers.none')}</p>
      ) : (
        <ul className="divide-y divide-line border-y border-line">
          {module.servers.map((server) => (
            <li key={server.id} className="flex flex-wrap items-center justify-between gap-3 py-3">
              <div className="min-w-0">
                <p className="font-medium break-words">
                  <bdi>{server.name}</bdi>
                </p>
                {server.commands === false ? (
                  <p className="text-sm text-wax">{t('module.servers.noCommands')}</p>
                ) : null}
              </div>
              <Button
                size="sm"
                aria-label={t('module.servers.leaveLabel', { name: server.name })}
                onClick={(event) => {
                  opener.current = event.currentTarget
                  leave.reset()
                  setLeaving(server)
                }}
              >
                {t('module.servers.leave')}
              </Button>
            </li>
          ))}
        </ul>
      )}
      {invite.error ? <Alert tone="error">{toMessage(invite.error).message}</Alert> : null}
      <div className="flex flex-wrap gap-2">
        <Button asChild variant={module.servers.length === 0 ? 'primary' : 'secondary'}>
          {/* Opens Discord at once; the server lets the bot stay from the same moment on. A middle
              click opens it too, and the context menu can copy it. */}
          <a
            href={bot.inviteUrl}
            target="_blank"
            rel="noopener noreferrer"
            onClick={() => invite.mutate()}
            onAuxClick={(event) => {
              if (event.button === 1) invite.mutate()
            }}
            onContextMenu={() => invite.mutate()}
          >
            <ExternalLink aria-hidden />
            {t('module.servers.invite')}
          </a>
        </Button>
        <Button onClick={() => void copy()}>
          {copied ? <Check aria-hidden /> : <Copy aria-hidden />}
          {copied ? t('module.servers.copied') : t('module.servers.copy')}
        </Button>
      </div>
      {showLink ? <CopyField label={t('module.servers.link')} value={bot.inviteUrl} /> : null}
      <p className="max-w-[68ch] text-sm text-muted">{t('module.servers.hint')}</p>
      {module.invitingUntil ? (
        <p role="status" className="text-sm">
          {t('module.servers.open', { time: time.format(new Date(module.invitingUntil)) })}
        </p>
      ) : null}
      <ConfirmDialog
        open={leaving !== null}
        onOpenChange={(open) => {
          if (!open) setLeaving(null)
        }}
        title={t('module.servers.leaveTitle', { name: leaving?.name ?? '' })}
        description={t('module.servers.leaveBody')}
        confirmLabel={t('module.servers.leave')}
        pending={leave.isPending}
        error={leave.error ? toMessage(leave.error).message : undefined}
        returnFocusTo={opener}
        onConfirm={() =>
          leaving &&
          leave.mutate(leaving.id, {
            onSuccess: () => {
              // Its button goes with the server.
              opener.current = heading.current
              setLeaving(null)
            },
          })
        }
      />
    </div>
  )
}

/** The saved token, which can only be replaced or removed. */
function SavedToken({ hint }: { hint: string }) {
  const { t } = useTranslation('recorder')
  const toMessage = useErrorMessage()
  const remove = useRemoveRecorderToken()
  const [replacing, setReplacing] = useState(false)
  const [removing, setRemoving] = useState(false)
  const opener = useRef<HTMLButtonElement>(null)
  return (
    <div className="flex flex-col gap-3 border-t border-line pt-4">
      <p className="text-sm">{t('module.token.saved', { hint })}</p>
      {replacing ? (
        <TokenForm onCancel={() => setReplacing(false)} onSaved={() => setReplacing(false)} />
      ) : (
        <div className="flex flex-wrap gap-2">
          <Button onClick={() => setReplacing(true)}>{t('module.token.replace')}</Button>
          <Button
            ref={opener}
            onClick={() => {
              remove.reset()
              setRemoving(true)
            }}
          >
            {t('module.token.remove')}
          </Button>
        </div>
      )}
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title={t('module.token.removeTitle')}
        description={t('module.token.removeBody')}
        confirmLabel={t('module.token.removeConfirm')}
        pending={remove.isPending}
        error={remove.error ? toMessage(remove.error).message : undefined}
        returnFocusTo={opener}
        onConfirm={() => remove.mutate(undefined, { onSuccess: () => setRemoving(false) })}
      />
    </div>
  )
}
