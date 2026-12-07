import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  type AssistantCloudChanges,
  type AssistantCloudTest,
  type AssistantModule,
  useDeleteAssistantKey,
  useSetAssistantCloud,
  useTestAssistantCloud,
} from '@/api/assistantModule'
import { ModuleSwitch } from '@/components/admin/ModuleCard'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog, Dialog, DialogClose, DialogContent } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { useErrorMessage } from '@/lib/errors'

/** What a click on the cloud model's controls waits for: the DM's consent to what leaves the network. */
type Consent = 'enable' | 'key' | 'rulebooks'

const CEILING_MIN = 50_000
const CEILING_MAX = 50_000_000

/**
 * The cloud model on the Assistant's card (ADR-155). Its warning is always on the page while the
 * section is: turning it on sends chats to Anthropic, so the DM reads that first, then confirms
 * with a checkbox in the same request that turns it on. The API key is a write-only field: it
 * goes to the server once, is gone from the form afterwards, and no answer carries it back.
 */
export function AssistantCloud({ module }: { module: AssistantModule }) {
  const { t } = useTranslation()
  const toMessage = useErrorMessage()
  const cloud = module.cloud
  const save = useSetAssistantCloud()
  const removeKey = useDeleteAssistantKey()
  const test = useTestAssistantCloud()
  const modelListId = useId()
  const rulebooksId = useId()
  // The key being typed lives only here, in this component's state.
  const [keyInput, setKeyInput] = useState('')
  const [replacing, setReplacing] = useState(false)
  const [edits, setEdits] = useState<{ model?: string; ceiling?: string }>({})
  const [consent, setConsent] = useState<Consent | null>(null)
  const [removing, setRemoving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [tested, setTested] = useState<AssistantCloudTest | null>(null)

  const model = edits.model ?? cloud.model
  const ceilingText = edits.ceiling ?? String(cloud.dailyTokenCeiling)
  const ceiling = /^\d+$/.test(ceilingText.trim()) ? Number(ceilingText.trim()) : Number.NaN
  const changed = model !== cloud.model || ceilingText !== String(cloud.dailyTokenCeiling)
  const ceilingBad = Number.isNaN(ceiling) || ceiling < CEILING_MIN || ceiling > CEILING_MAX
  const showKeyField = !cloud.keySet || replacing

  const send = (changes: AssistantCloudChanges, after?: () => void) => {
    setSaved(false)
    setTested(null)
    save.mutate(changes, {
      onSuccess: () => {
        setConsent(null)
        after?.()
      },
      // The key never stays in the form, whether the save worked or not, so a key's consent
      // dialog closes too (the error shows on the form): a second confirm would send no key.
      onSettled: () => {
        if (changes.key !== undefined) {
          setConsent(null)
          setKeyInput('')
          setReplacing(false)
        }
      },
    })
  }

  const saveKey = () => {
    const key = keyInput.trim()
    if (!key) return
    // A new key while the cloud is on is another account that receives every chat: same consent.
    if (cloud.enabled) setConsent('key')
    else send({ key })
  }

  const confirmConsent = () => {
    if (consent === 'enable') send({ enabled: true, acknowledge: true })
    else if (consent === 'rulebooks') send({ includeSourcebooks: true, acknowledge: true })
    else if (consent === 'key') send({ key: keyInput.trim(), acknowledge: true })
  }

  const saveSettings = () => {
    const changes: AssistantCloudChanges = {}
    if (model !== cloud.model) changes.model = model.trim()
    if (ceilingText !== String(cloud.dailyTokenCeiling)) changes.dailyTokenCeiling = ceiling
    send(changes, () => {
      setEdits({})
      setSaved(true)
    })
  }

  const runTest = () => {
    setTested(null)
    test.mutate(undefined, { onSuccess: setTested })
  }

  const error = save.error ?? removeKey.error ?? test.error
  const busy = save.isPending || removeKey.isPending

  return (
    <section
      aria-labelledby={`${modelListId}-title`}
      className="flex flex-col gap-4 border-t border-line pt-4"
    >
      <div className="flex flex-wrap items-center gap-3">
        <h3 id={`${modelListId}-title`} className="font-serif text-lg font-semibold">
          {t('admin.modules.assistant.cloud.title')}
        </h3>
        {cloud.enabled ? (
          <span className="rounded-sm border border-wax/50 px-1.5 py-0.5 text-xs font-medium">
            {t('admin.modules.assistant.cloud.badge')}
          </span>
        ) : null}
      </div>

      <Alert tone="warning">{t('admin.modules.assistant.cloud.warning')}</Alert>

      {!cloud.allowed ? <Alert>{t('admin.modules.assistant.cloud.blocked')}</Alert> : null}
      {cloud.allowed && cloud.state !== 'off' && cloud.state !== 'on' ? (
        <Alert tone="error">{t(`admin.modules.assistant.cloud.state.${cloud.state}`)}</Alert>
      ) : null}
      {error ? <Alert tone="error">{toMessage(error).message}</Alert> : null}

      {cloud.allowed ? (
        <>
          <ModuleSwitch
            label={t('admin.modules.assistant.cloud.switch')}
            stateLabel={
              cloud.enabled ? t('admin.modules.assistant.state.on') : t('admin.modules.assistant.state.off')
            }
            hint={t('admin.modules.assistant.cloud.hint')}
            checked={cloud.enabled}
            disabled={busy || (!cloud.enabled && !cloud.keySet)}
            onToggle={() => {
              if (cloud.enabled) send({ enabled: false })
              else setConsent('enable')
            }}
          />
          {cloud.enabled && !module.enabled ? (
            <Alert>{t('admin.modules.assistant.cloud.assistantOff')}</Alert>
          ) : null}
          {cloud.enabled && module.local.source !== 'none' ? (
            <p className="text-sm text-muted">{t('admin.modules.assistant.cloud.localUnused')}</p>
          ) : null}

          <div className="flex flex-col gap-2">
            {cloud.keySet ? (
              <p className="text-sm">
                {cloud.keyHint
                  ? t('admin.modules.assistant.cloud.key.saved', { hint: cloud.keyHint })
                  : t('admin.modules.assistant.cloud.key.savedNoHint')}
              </p>
            ) : (
              <p className="text-sm text-muted">{t('admin.modules.assistant.cloud.key.none')}</p>
            )}
            {showKeyField ? (
              <form
                className="flex flex-col gap-2"
                onSubmit={(event) => {
                  event.preventDefault()
                  saveKey()
                }}
              >
                <Field
                  label={t('admin.modules.assistant.cloud.key.label')}
                  hint={t('admin.modules.assistant.cloud.key.helper')}
                >
                  <Input
                    type="password"
                    autoComplete="off"
                    spellCheck={false}
                    value={keyInput}
                    onChange={(event) => setKeyInput(event.target.value)}
                  />
                </Field>
                <div className="flex flex-wrap gap-2">
                  <Button type="submit" variant="primary" disabled={busy || keyInput.trim() === ''}>
                    {t('admin.modules.assistant.cloud.key.save')}
                  </Button>
                  {replacing ? (
                    <Button
                      onClick={() => {
                        setReplacing(false)
                        setKeyInput('')
                      }}
                    >
                      {t('admin.modules.assistant.cloud.key.cancelReplace')}
                    </Button>
                  ) : null}
                </div>
              </form>
            ) : (
              <div className="flex flex-wrap gap-2">
                <Button onClick={() => setReplacing(true)}>
                  {t('admin.modules.assistant.cloud.key.replace')}
                </Button>
                <Button onClick={() => setRemoving(true)}>
                  {t('admin.modules.assistant.cloud.key.remove')}
                </Button>
                <Button onClick={runTest} disabled={test.isPending}>
                  {t('admin.modules.assistant.cloud.test.button')}
                </Button>
              </div>
            )}
            {tested ? <TestResult result={tested} /> : null}
          </div>

          <div className="flex flex-col gap-3">
            <Field
              label={t('admin.modules.assistant.cloud.model.label')}
              hint={t('admin.modules.assistant.cloud.model.hint')}
            >
              <Input
                list={modelListId}
                autoComplete="off"
                spellCheck={false}
                value={model}
                onChange={(event) => setEdits((current) => ({ ...current, model: event.target.value }))}
              />
            </Field>
            <datalist id={modelListId}>
              {cloud.modelChoices.map((choice) => (
                <option key={choice} value={choice} />
              ))}
            </datalist>
            <Field
              label={t('admin.modules.assistant.cloud.ceiling.label')}
              hint={t('admin.modules.assistant.cloud.ceiling.hint')}
            >
              <Input
                type="number"
                inputMode="numeric"
                min={CEILING_MIN}
                max={CEILING_MAX}
                step={10_000}
                value={ceilingText}
                onChange={(event) => setEdits((current) => ({ ...current, ceiling: event.target.value }))}
              />
            </Field>
            <div className="flex flex-wrap items-center gap-3">
              <Button onClick={saveSettings} disabled={busy || !changed || ceilingBad || model.trim() === ''}>
                {t('admin.modules.assistant.cloud.settings.save')}
              </Button>
              {saved ? (
                <span role="status" className="text-sm text-muted">
                  {t('admin.modules.assistant.cloud.settings.saved')}
                </span>
              ) : null}
            </div>
          </div>

          <div className="flex items-start gap-2 text-sm">
            <input
              id={rulebooksId}
              type="checkbox"
              className="mt-1"
              aria-describedby={`${rulebooksId}-hint`}
              checked={cloud.includeSourcebooks}
              disabled={busy}
              onChange={(event) => {
                if (event.target.checked) setConsent('rulebooks')
                else send({ includeSourcebooks: false })
              }}
            />
            <div>
              <label htmlFor={rulebooksId} className="font-medium">
                {t('admin.modules.assistant.cloud.rulebooks.label')}
              </label>
              <p id={`${rulebooksId}-hint`} className="text-muted">
                {t('admin.modules.assistant.cloud.rulebooks.hint')}
              </p>
            </div>
          </div>
        </>
      ) : null}

      <ConsentDialog
        kind={consent}
        assistantOn={module.enabled}
        pending={save.isPending}
        error={save.error ? toMessage(save.error).message : undefined}
        onCancel={() => {
          setConsent(null)
          save.reset()
        }}
        onConfirm={confirmConsent}
      />
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title={t('admin.modules.assistant.cloud.key.removeConfirm.title')}
        description={t('admin.modules.assistant.cloud.key.removeConfirm.body')}
        confirmLabel={t('admin.modules.assistant.cloud.key.removeConfirm.button')}
        pending={removeKey.isPending}
        error={removeKey.error ? toMessage(removeKey.error).message : undefined}
        onConfirm={() => {
          setTested(null)
          removeKey.mutate(undefined, { onSuccess: () => setRemoving(false) })
        }}
      />
    </section>
  )
}

/** The fixed sentence for what the key test found: nothing Anthropic wrote is shown. */
function TestResult({ result }: { result: AssistantCloudTest }) {
  const { t } = useTranslation()
  const key = result.ok
    ? 'ok'
    : result.state === 'keyRejected'
      ? 'invalidKey'
      : result.state === 'modelNotFound'
        ? 'unknownModel'
        : result.state === 'rateLimited'
          ? 'rateLimited'
          : 'unreachable'
  return (
    <p role="status" className="text-sm">
      {t(`admin.modules.assistant.cloud.test.${key}`)}
    </p>
  )
}

/** The confirmation that comes with every change that sends more to Anthropic. */
function ConsentDialog({
  kind,
  assistantOn,
  pending,
  error,
  onCancel,
  onConfirm,
}: {
  kind: Consent | null
  assistantOn: boolean
  pending: boolean
  error: string | undefined
  onCancel: () => void
  onConfirm: () => void
}) {
  const { t } = useTranslation()
  const prefix = kind === 'key' ? 'key' : kind === 'rulebooks' ? 'rulebooks' : null
  const title = prefix
    ? t(`admin.modules.assistant.cloud.confirm.${prefix}Title`)
    : t('admin.modules.assistant.cloud.confirm.title')
  const body = prefix
    ? t(`admin.modules.assistant.cloud.confirm.${prefix}Body`)
    : t('admin.modules.assistant.cloud.confirm.body')
  return (
    <Dialog
      open={kind !== null}
      onOpenChange={(open) => {
        if (!open) onCancel()
      }}
    >
      <DialogContent title={title} description={body}>
        {kind ? (
          <ConsentForm
            kind={kind}
            assistantOn={assistantOn}
            pending={pending}
            error={error}
            onConfirm={onConfirm}
          />
        ) : null}
      </DialogContent>
    </Dialog>
  )
}

/** Its checkbox starts unticked every time the dialog opens. */
function ConsentForm({
  kind,
  assistantOn,
  pending,
  error,
  onConfirm,
}: {
  kind: Consent
  assistantOn: boolean
  pending: boolean
  error: string | undefined
  onConfirm: () => void
}) {
  const { t } = useTranslation()
  const [checked, setChecked] = useState(false)
  const checkbox =
    kind === 'rulebooks'
      ? t('admin.modules.assistant.cloud.confirm.rulebooksCheckbox')
      : t('admin.modules.assistant.cloud.confirm.checkbox')
  const button =
    kind === 'rulebooks'
      ? t('admin.modules.assistant.cloud.confirm.rulebooksButton')
      : kind === 'key'
        ? t('admin.modules.assistant.cloud.confirm.keyButton')
        : t('admin.modules.assistant.cloud.confirm.button')
  return (
    <div className="flex flex-col gap-3">
      {kind === 'enable' ? (
        <p className="text-sm">
          {assistantOn
            ? t('admin.modules.assistant.cloud.confirm.assistantOn')
            : t('admin.modules.assistant.cloud.confirm.assistantOff')}
        </p>
      ) : null}
      <label className="flex items-start gap-2 text-sm">
        <input
          type="checkbox"
          className="mt-1"
          checked={checked}
          onChange={(event) => setChecked(event.target.checked)}
        />
        <span>{checkbox}</span>
      </label>
      {error ? <Alert tone="error">{error}</Alert> : null}
      <div className="flex justify-end gap-2">
        <DialogClose asChild>
          <Button variant="secondary">{t('common.cancel')}</Button>
        </DialogClose>
        <Button variant="primary" disabled={!checked || pending} onClick={onConfirm}>
          {button}
        </Button>
      </div>
    </div>
  )
}
