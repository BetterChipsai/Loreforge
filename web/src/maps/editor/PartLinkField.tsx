import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { CircleAlert, FilePlus2 } from 'lucide-react'
import { useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type MapView, mapsQuery, type PinLink, type PinView } from '@/api/maps'
import type { ViewerScope } from '@/api/viewer'
import { Button } from '@/components/ui/button'
import { Field } from '@/components/ui/field'
import type { PageKind } from '@/kinds/meta'
import { type PickedPage, PagePicker } from '@/kinds/relations/PagePicker'
import type { PlaceKind } from '@/maps/places'

import { CreatePageDialog } from './CreatePageDialog'
import { type LinkChoice, linkChoice, linkedMapId, linkedPageId } from './editorModel'
import type { PartDm } from './partFields'
import type { MapWrite } from './writes'

/** Where a pin or an area leads, as the DM sees it. */
export interface LinkedPart {
  linkPage?: PinView['linkPage']
  linkMap?: PinView['linkMap']
  dm?: PartDm | null | undefined
}

export interface PartLinkFieldProps {
  map: MapView
  part: LinkedPart
  /** What the copy calls the part ("Create page from pin", "… from area"). */
  noun: PlaceKind
  /** The part's label as the DM last set it (its save may still be under way): a new page's title. */
  label: string
  scope: ViewerScope
  write: MapWrite
  /** Sends the part's new link (`null`: its own description); answers with the map. */
  saveLink: (link: PinLink | null) => Promise<MapView>
  /** The kind a page made from the part starts as. */
  defaultKind: PageKind
  /** What the status line says once a page made from the part is linked, given its title. */
  doneMessage: (title: string) => string
}

/**
 * Where a pin or an area leads (SPEC §8): nowhere (its own description), a page, or another map of
 * the universe. The DM sees when the target is narrower than the part, in the trash, or gone.
 */
export function PartLinkField({
  map,
  part,
  noun,
  label,
  scope,
  write,
  saveLink,
  defaultKind,
  doneMessage,
}: PartLinkFieldProps) {
  const { t } = useTranslation('mapEditor')
  const name = useId()
  const copy = noun === 'area' ? 'areaLink' : 'link'
  const link = part.dm?.link
  const [choice, setChoice] = useState<LinkChoice>(() => linkChoice(link))
  // The page picker shows the linked page; "Choose another" clears it until a page is picked.
  const [cleared, setCleared] = useState(false)
  const [picked, setPicked] = useState<PickedPage>()
  const [creating, setCreating] = useState(false)
  const createButton = useRef<HTMLButtonElement>(null)
  const maps = useQuery({ ...mapsQuery(scope, map.universe.id), enabled: choice === 'map' })
  const others = (maps.data ?? []).filter((other) => other.id !== map.id)

  const linkedPage =
    part.linkPage && linkedPageId(link) === part.linkPage.id
      ? { id: part.linkPage.id, title: part.linkPage.title, kind: part.linkPage.kind }
      : undefined
  const pageValue = cleared ? undefined : (picked ?? linkedPage)

  const save = (next: PinLink | null) =>
    write(
      () => saveLink(next),
      (reply) => reply,
    )

  const choose = (next: LinkChoice) => {
    setChoice(next)
    // Choosing a page or map links once one is picked; "its description" unlinks right away.
    if (next === 'none' && link) void save(null)
  }

  const status = part.dm?.linkStatus
  const target = linkChoice(link)
  const hint =
    status === undefined || status === null || status === 'ok' || target === 'none'
      ? undefined
      : target === 'page'
        ? {
            narrower: t(`${copy}.pageNarrower`),
            deleted: t('link.pageDeleted'),
            missing: t('link.pageMissing'),
          }[status]
        : {
            narrower: t(`${copy}.mapNarrower`),
            deleted: t('link.mapMissing'),
            missing: t('link.mapMissing'),
          }[status]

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
                {part.linkMap?.title ?? t('link.goneMap')}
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
          {t(`${copy}.createPage`)}
        </Button>
        {part.linkPage && target === 'page' ? (
          <Link
            to="/edit/$pageId"
            params={{ pageId: part.linkPage.id }}
            className="text-sm underline underline-offset-4"
          >
            {t('link.editPage', { title: part.linkPage.title })}
          </Link>
        ) : null}
      </div>

      {creating ? (
        <CreatePageDialog
          map={map}
          title={label}
          defaultKind={defaultKind}
          copy={noun === 'area' ? 'createAreaPage' : 'createPage'}
          link={(pageId, done) =>
            write(
              () => saveLink({ page: pageId }),
              (reply) => reply,
              done,
            )
          }
          doneMessage={doneMessage}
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
