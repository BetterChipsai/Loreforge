import { useMutation, useQueryClient } from '@tanstack/react-query'
import { useRouter } from '@tanstack/react-router'
import { Crosshair, Eye, RotateCcw, Trash2, X } from 'lucide-react'
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { type Audience, contentChanged } from '@/api/content'
import { deleteMap, mapChanged, mapKeys, updateMap } from '@/api/maps'
import { usePlayers } from '@/api/users'
import { useViewerScope } from '@/api/viewer'
import { AudienceControl } from '@/components/audience'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { RichTextEditor } from '@/editor/RichTextEditor'
import { PagePicker, type PickedPage } from '@/kinds/relations/PagePicker'
import { ALL_PLAYERS, DM_ONLY, intersectAudience, sameAudience } from '@/lib/audience'
import { useErrorMessage } from '@/lib/errors'

import { useUnsaved } from '../unsaved'
import type { MapSettingsPanelProps } from './contracts'
import { useMapWrites, usePendingValue } from './hooks'
import { afterSave, AUTOSAVE_MS, scaleOf, type TextDraft, textChanges, textDirty, textDraftOf } from './logic'
import { InlineError, PanelHeading, SaveIndicator, type SaveState } from './parts'

/** What a map can show (SPEC §8): a region or a site, which then lists the map. */
const DEPICTABLE = ['region', 'site'] as const

/** Fields whose errors show next to them; any other error shows at the top. */
const OWN_FIELDS = new Set([
  'title',
  'description',
  'baseLabel',
  'depictsPageId',
  'scale',
  'defaultView',
  'audience',
])

/**
 * The map's own settings: title, description, the base image's name, the region or site it shows,
 * scale, default view, audience and deletion. Typed fields save once typing pauses; choices save
 * at once. The save state says where things stand.
 */
export function MapSettingsPanel(props: MapSettingsPanelProps) {
  // The drafts belong to one map: another map starts over.
  return <Settings key={props.map.id} {...props} />
}

function Settings({ map, onChanged, currentView }: MapSettingsPanelProps) {
  const { t } = useTranslation('mapSettings')
  const { t: maps } = useTranslation('maps')
  const scope = useViewerScope()
  const router = useRouter()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const { players, names } = usePlayers(scope.isDm)
  const writes = useMapWrites(onChanged)
  const ids = {
    heading: useId(),
    description: useId(),
    scaleHint: useId(),
    scaleError: useId(),
    distance: useId(),
    unit: useId(),
    view: useId(),
  }
  const dm = map.dm

  // Typed fields: saved after a pause, only what changed and only what is complete.
  const [draft, setDraft] = useState<TextDraft>(() => textDraftOf(map))
  const [unsaved, setUnsaved] = useState(false)
  const [scaleTouched, setScaleTouched] = useState(false)
  const latest = useRef(draft)
  const saved = useRef(draft)
  const timer = useRef<number | undefined>(undefined)
  const deleted = useRef(false)

  const flush = async () => {
    window.clearTimeout(timer.current)
    await writes.run(async () => {
      const sent = latest.current
      const patch = textChanges(saved.current, sent)
      if (Object.keys(patch).length === 0) return null
      const view = await updateMap(map.id, patch)
      saved.current = afterSave(saved.current, sent, patch)
      return view
    })
    // Still unsaved: typed meanwhile, not complete yet (a blank title, half a scale), or failed.
    setUnsaved(textDirty(saved.current, latest.current))
  }

  const change = (patch: Partial<TextDraft>) => {
    latest.current = { ...latest.current, ...patch }
    setDraft(latest.current)
    setUnsaved(true)
    window.clearTimeout(timer.current)
    timer.current = window.setTimeout(() => void flush(), AUTOSAVE_MS)
  }

  // A last save when the panel goes away (another panel, or leaving the editor).
  const flushRef = useRef(flush)
  useLayoutEffect(() => {
    flushRef.current = flush
  })
  useEffect(
    () => () => {
      if (!deleted.current) void flushRef.current()
    },
    [],
  )
  // Typed and not saved yet (waiting, refused, or not complete): leaving the editor saves it first,
  // or asks. A deleted map has nothing left to save.
  useUnsaved({
    unsaved: () => !deleted.current && textDirty(saved.current, latest.current),
    flush: () => {
      if (!deleted.current) void flush()
    },
  })

  // Choices: saved at once, shown as chosen until the reply is in.
  const audience = usePendingValue<Audience>(dm?.audience ?? DM_ONLY, sameAudience)
  const universeAudience = dm?.universeAudience
  const effective = useMemo(
    () => intersectAudience(audience.value, universeAudience ?? ALL_PLAYERS),
    [audience.value, universeAudience],
  )
  const chooseAudience = (next: Audience) => {
    audience.choose(next)
    // "Specific players" with nobody ticked yet is DM-only, as the control says.
    void writes
      .run(() => updateMap(map.id, { audience: next }))
      .then((view) => {
        if (!view) audience.clear()
      })
  }

  const depicts = usePendingValue<PickedPage | null>(
    map.depicts ? { id: map.depicts.id, title: map.depicts.title, kind: map.depicts.kind } : null,
    (a, b) => a?.id === b?.id,
  )
  const [picking, setPicking] = useState(false)
  // Removing the page, or keeping it after all, takes away the focused button: focus moves on.
  const pickerBox = useRef<HTMLDivElement>(null)
  const removeButton = useRef<HTMLButtonElement>(null)
  const focusNext = useRef<'search' | 'remove' | null>(null)
  useEffect(() => {
    const next = focusNext.current
    if (!next) return
    focusNext.current = null
    if (next === 'remove') removeButton.current?.focus()
    else pickerBox.current?.querySelector('input')?.focus()
  })
  const chooseDepicted = (page: PickedPage | null) => {
    setPicking(false)
    depicts.choose(page)
    void writes
      .run(() => updateMap(map.id, { depictsPageId: page?.id ?? null }))
      .then((view) => {
        if (!view) depicts.clear()
      })
  }

  const [noView, setNoView] = useState(false)
  const takeCurrentView = () => {
    const view = currentView()
    setNoView(!view)
    if (view) void writes.run(() => updateMap(map.id, { defaultView: view }))
  }

  const [deleting, setDeleting] = useState(false)
  const remove = useMutation({
    mutationFn: () => {
      // What is still waiting to be saved goes with the map.
      window.clearTimeout(timer.current)
      return deleteMap(map.id)
    },
    onSuccess: async () => {
      deleted.current = true
      setDeleting(false)
      // Whatever still waited went with the map: nothing for the unsaved-changes guard to hold.
      await router.navigate({ to: '/maps', ignoreBlocker: true })
      queryClient.removeQueries({ queryKey: mapKeys.map(scope, map.id) })
      mapChanged(queryClient, scope)
    },
    onError: () => {
      if (textDirty(saved.current, latest.current)) void flush()
    },
  })

  const quickCreate = async (title: string) => {
    const page = await unwrap(
      fetchClient.POST('/api/v1/pages', { body: { universeId: map.universe.id, title } }),
    )
    contentChanged(queryClient)
    return { id: page.id, title: page.title }
  }

  const mentions = dm?.mentions
  const env = useMemo(
    () => ({
      players,
      names,
      // Secret blocks in the description are narrowed by the map (INV-3).
      pageEffective: effective,
      mentionStatus: new Map((mentions ?? []).map((mention) => [mention.pageId, mention.status])),
    }),
    [players, names, effective, mentions],
  )

  const failure = writes.failure ? toMessage(writes.failure.error) : undefined
  const fieldError = (field: string) => (failure?.field === field ? failure.message : undefined)
  const generalError =
    failure && !(failure.field && OWN_FIELDS.has(failure.field)) ? failure.message : undefined
  const state: SaveState = writes.saving ? 'saving' : failure ? 'error' : unsaved ? 'pending' : 'saved'
  const scaleError =
    scaleTouched && scaleOf(draft.scale) === undefined ? t('settings.scaleInvalid') : fieldError('scale')
  const depicted = depicts.value

  return (
    <section aria-labelledby={ids.heading} className="flex flex-col gap-5">
      <PanelHeading id={ids.heading} aside={<SaveIndicator state={state} />}>
        {t('settings.title')}
      </PanelHeading>
      {generalError ? <Alert tone="error">{generalError}</Alert> : null}

      <Field
        label={t('settings.mapTitle')}
        error={draft.title.trim() ? fieldError('title') : t('settings.titleRequired')}
      >
        <Input
          className="font-serif text-lg font-semibold"
          value={draft.title}
          maxLength={200}
          onChange={(event) => change({ title: event.target.value })}
        />
      </Field>

      <div className="flex flex-col gap-2">
        <h3 id={ids.description} className="text-sm font-medium">
          {t('settings.description')}
        </h3>
        <p className="text-sm text-muted">{t('settings.descriptionHint')}</p>
        {fieldError('description') ? <InlineError>{fieldError('description')}</InlineError> : null}
        <RichTextEditor
          profile="map"
          content={draft.description}
          labelledBy={ids.description}
          env={env}
          onQuickCreate={quickCreate}
          onChange={(description) => change({ description })}
          toolbarClassName="top-14 xl:top-0"
        />
      </div>

      <Field
        label={t('settings.baseLabel')}
        hint={t('settings.baseLabelHint')}
        error={fieldError('baseLabel')}
      >
        <Input
          value={draft.baseLabel}
          maxLength={100}
          placeholder={maps('baseLabel')}
          onChange={(event) => change({ baseLabel: event.target.value })}
        />
      </Field>

      <div className="flex flex-col gap-2">
        {/* One picker throughout, so its own focus handling carries over between its states. */}
        <div className="flex items-end gap-2">
          <div ref={pickerBox} className="min-w-0 flex-1">
            <PagePicker
              label={t('settings.depicts')}
              kinds={DEPICTABLE}
              exclude=""
              value={picking ? undefined : (depicted ?? undefined)}
              onChange={(page) => (page ? chooseDepicted(page) : setPicking(true))}
            />
          </div>
          {depicted && !picking ? (
            <Button
              ref={removeButton}
              variant="ghost"
              size="sm"
              aria-label={t('settings.depictsRemoveLabel', { title: depicted.title })}
              onClick={() => {
                focusNext.current = 'search'
                chooseDepicted(null)
              }}
            >
              <X aria-hidden />
              {t('settings.depictsRemove')}
            </Button>
          ) : null}
        </div>
        {picking && depicted ? (
          <Button
            variant="ghost"
            size="sm"
            className="self-start"
            onClick={() => {
              focusNext.current = 'remove'
              setPicking(false)
            }}
          >
            {t('settings.depictsKeep', { title: depicted.title })}
          </Button>
        ) : null}
        {!depicted && dm?.depictsPageId ? (
          <div className="flex flex-wrap items-center gap-2 text-sm text-wax">
            <p>{t('settings.depictsGone')}</p>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                focusNext.current = 'search'
                chooseDepicted(null)
              }}
            >
              <X aria-hidden />
              {t('settings.depictsRemove')}
            </Button>
          </div>
        ) : null}
        <p className="text-sm text-muted">{t('settings.depictsHint')}</p>
        {fieldError('depictsPageId') ? <InlineError>{fieldError('depictsPageId')}</InlineError> : null}
      </div>

      <fieldset className="flex flex-col gap-2" aria-describedby={ids.scaleHint}>
        <legend className="mb-1 text-sm font-medium">{t('settings.scale')}</legend>
        <p id={ids.scaleHint} className="text-sm text-muted">
          {t('settings.scaleHint')}
        </p>
        <div className="flex flex-wrap items-end gap-3">
          <div className="flex w-36 flex-col gap-1.5">
            <label htmlFor={ids.distance} className="text-sm">
              {t('settings.scaleDistance')}
            </label>
            <Input
              id={ids.distance}
              inputMode="decimal"
              autoComplete="off"
              value={draft.scale.distance}
              aria-invalid={scaleError ? true : undefined}
              aria-describedby={scaleError ? ids.scaleError : undefined}
              onChange={(event) => change({ scale: { ...draft.scale, distance: event.target.value } })}
              onBlur={() => setScaleTouched(true)}
            />
          </div>
          <div className="flex w-36 flex-col gap-1.5">
            <label htmlFor={ids.unit} className="text-sm">
              {t('settings.scaleUnit')}
            </label>
            <Input
              id={ids.unit}
              maxLength={20}
              autoComplete="off"
              placeholder={t('settings.scaleUnitPlaceholder')}
              value={draft.scale.unit}
              aria-invalid={scaleError ? true : undefined}
              aria-describedby={scaleError ? ids.scaleError : undefined}
              onChange={(event) => change({ scale: { ...draft.scale, unit: event.target.value } })}
              onBlur={() => setScaleTouched(true)}
            />
          </div>
          {draft.scale.distance || draft.scale.unit ? (
            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                setScaleTouched(false)
                change({ scale: { distance: '', unit: '' } })
                void flush()
              }}
            >
              <X aria-hidden />
              {t('settings.scaleRemove')}
            </Button>
          ) : null}
        </div>
        {scaleError ? (
          <p id={ids.scaleError} className="text-sm text-wax">
            {scaleError}
          </p>
        ) : null}
      </fieldset>

      <section aria-labelledby={ids.view} className="flex flex-col gap-2">
        <h3 id={ids.view} className="text-sm font-medium">
          {t('settings.defaultView')}
        </h3>
        <p className="text-sm text-muted" aria-live="polite">
          {!map.image
            ? t('settings.defaultViewNoImage')
            : map.defaultView
              ? t('settings.defaultViewSet')
              : t('settings.defaultViewNone')}
        </p>
        <div className="flex flex-wrap gap-2">
          <Button variant="secondary" size="sm" disabled={!map.image} onClick={takeCurrentView}>
            <Crosshair aria-hidden />
            {t('settings.useCurrentView')}
          </Button>
          <Button
            variant="ghost"
            size="sm"
            disabled={!map.defaultView}
            aria-label={t('settings.resetViewLabel')}
            onClick={() => {
              setNoView(false)
              void writes.run(() => updateMap(map.id, { defaultView: null }))
            }}
          >
            <RotateCcw aria-hidden />
            {t('settings.resetView')}
          </Button>
        </div>
        {noView ? <InlineError>{t('settings.noCurrentView')}</InlineError> : null}
        {fieldError('defaultView') ? <InlineError>{fieldError('defaultView')}</InlineError> : null}
      </section>

      {dm ? (
        <div className="flex flex-col gap-2">
          <AudienceControl
            legend={t('settings.audience')}
            value={audience.value}
            onChange={chooseAudience}
            players={players}
            effective={effective}
          />
          <p className="text-sm text-muted">{t('settings.audienceHint')}</p>
          {audience.value.kind !== 'allPlayers' ? (
            <Button
              variant="secondary"
              size="sm"
              className="self-start"
              onClick={() => chooseAudience(ALL_PLAYERS)}
            >
              <Eye aria-hidden />
              {t('settings.revealMap')}
            </Button>
          ) : null}
          {fieldError('audience') ? <InlineError>{fieldError('audience')}</InlineError> : null}
        </div>
      ) : null}

      <div className="border-t border-line pt-4">
        <Button
          variant="secondary"
          size="sm"
          onClick={() => {
            remove.reset()
            setDeleting(true)
          }}
        >
          <Trash2 aria-hidden />
          {t('settings.delete')}
        </Button>
      </div>
      <ConfirmDialog
        open={deleting}
        onOpenChange={setDeleting}
        title={t('settings.deleteTitle', { title: map.title })}
        description={t('settings.deleteBody')}
        confirmLabel={t('settings.delete')}
        pending={remove.isPending}
        error={remove.error ? toMessage(remove.error).message : undefined}
        onConfirm={() => remove.mutate()}
      />
    </section>
  )
}
