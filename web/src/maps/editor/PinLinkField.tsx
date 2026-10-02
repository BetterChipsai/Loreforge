import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { CircleAlert, FilePlus2 } from 'lucide-react'
import { useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type MapView, mapsQuery, type PinLink, type PinView, updatePin } from '@/api/maps'
import type { ViewerScope } from '@/api/viewer'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import { type PickedPage, PagePicker } from '@/kinds/relations/PagePicker'

import { CreatePageDialog } from './CreatePageDialog'
import { type LinkChoice, linkChoice, linkedMapId, linkedPageId } from './editorModel'
import type { MapWrite } from './writes'

/**
 * Where a pin leads (SPEC §8): nowhere (its own description), a page, or another map of the
 * universe. The DM sees when the target is narrower than the pin, in the trash, or gone.
 */
export function PinLinkField({
  map,
  pin,
  label,
  scope,
  write,
}: {
  map: MapView
  pin: PinView
  /** The pin's label as the DM last set it (its save may still be under way): a new page's title. */
  label: string
  scope: ViewerScope
  write: MapWrite
}) {
  const { t } = useTranslation('mapEditor')
  const name = useId()
  const link = pin.dm?.link
  const [choice, setChoice] = useState<LinkChoice>(() => linkChoice(link))
  // The page picker shows the linked page; "Choose another" clears it until a page is picked.
  const [cleared, setCleared] = useState(false)
  const [picked, setPicked] = useState<PickedPage>()
  const [creating, setCreating] = useState(false)
  const createButton = useRef<HTMLButtonElement>(null)
  const maps = useQuery({ ...mapsQuery(scope, map.universe.id), enabled: choice === 'map' })
  const others = (maps.data ?? []).filter((other) => other.id !== map.id)

  const linkedPage =
    pin.linkPage && linkedPageId(link) === pin.linkPage.id
      ? { id: pin.linkPage.id, title: pin.linkPage.title, kind: pin.linkPage.kind }
      : undefined
  const pageValue = cleared ? undefined : (picked ?? linkedPage)

  const save = (next: PinLink | null) =>
    write(
      () => updatePin(pin.id, { link: next }),
      (reply) => reply,
    )

  const choose = (next: LinkChoice) => {
    setChoice(next)
    // Choosing a page or map links once one is picked; "its description" unlinks right away.
    if (next === 'none' && link) void save(null)
  }

  const status = pin.dm?.linkStatus
  const target = linkChoice(link)
  const hint =
    status === undefined || status === null || status === 'ok' || target === 'none'
      ? undefined
      : target === 'page'
        ? {
            narrower: t('link.pageNarrower'),
            deleted: t('link.pageDeleted'),
            missing: t('link.pageMissing'),
          }[status]
        : { narrower: t('link.mapNarrower'), deleted: t('link.mapMissing'), missing: t('link.mapMissing') }[
            status
          ]

  const options: [LinkChoice, string][] = [
    ['none', t('link.none')],
    ['page', t('link.page')],
    ['map', t('link.map')],
  ]

  return (
    <div className="flex flex-col gap-3">
      <fieldset className="flex flex-col gap-2">
        <legend className="mb-1 text-sm font-medium">{t('link.legend')}</legend>
        <div className="flex flex-wrap gap-x-4 gap-y-2">
          {options.map(([value, label]) => (
            <label key={value} className="inline-flex min-h-6 items-center gap-2 text-sm">
              <input
                type="radio"
                name={name}
                className="size-4 accent-[var(--verdigris)]"
                checked={choice === value}
                onChange={() => choose(value)}
              />
              {label}
            </label>
          ))}
        </div>
      </fieldset>

      {choice === 'page' ? (
        <PagePicker
          label={t('link.pageLabel')}
          kinds={undefined}
          exclude=""
          value={pageValue}
          onChange={(page) => {
            setCleared(page === undefined)
            setPicked(page)
            if (page && page.id !== linkedPageId(link)) void save({ page: page.id })
          }}
        />
      ) : null}

      {choice === 'map' ? (
        <Field
          label={t('link.mapLabel')}
          hint={others.length === 0 && maps.isSuccess ? t('link.noMaps') : undefined}
        >
          <select
            className="h-10 rounded-sm border border-control-border bg-surface px-2 text-sm"
            value={linkedMapId(link) ?? ''}
            onChange={(event) => {
              if (event.target.value) void save({ map: event.target.value })
            }}
          >
            <option value="" disabled>
              {t('link.chooseMap')}
            </option>
            {others.map((other) => (
              <option key={other.id} value={other.id}>
                {other.title}
              </option>
            ))}
            {/* A linked map that is gone still names the choice, so the select isn't blank. */}
            {linkedMapId(link) && !others.some((other) => other.id === linkedMapId(link)) ? (
              <option value={linkedMapId(link)} disabled>
                {pin.linkMap?.title ?? t('link.goneMap')}
              </option>
            ) : null}
          </select>
        </Field>
      ) : null}

      {hint ? (
        <p className="flex items-start gap-1.5 text-sm text-wax">
          <CircleAlert className="mt-0.5 size-4 shrink-0" aria-hidden />
          {hint}
        </p>
      ) : null}

      <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
        <Button ref={createButton} variant="secondary" size="sm" onClick={() => setCreating(true)}>
          <FilePlus2 aria-hidden />
          {t('link.createPage')}
        </Button>
        {pin.linkPage && target === 'page' ? (
          <Link
            to="/edit/$pageId"
            params={{ pageId: pin.linkPage.id }}
            className="text-sm underline underline-offset-4"
          >
            {t('link.editPage', { title: pin.linkPage.title })}
          </Link>
        ) : null}
      </div>

      {creating ? (
        <CreatePageDialog
          map={map}
          pin={pin}
          title={label}
          write={write}
          returnFocusTo={createButton}
          onClose={() => setCreating(false)}
          onLinked={() => {
            setChoice('page')
            setCleared(false)
            setPicked(undefined)
          }}
        />
      ) : null}
    </div>
  )
}
