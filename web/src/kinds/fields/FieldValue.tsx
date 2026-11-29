import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import { mapHref } from '@/api/maps'
import { RichText, type RichTextContext } from '@/components/RichText'
import { cn } from '@/lib/cn'

import type { FieldMeta, PageKind } from '../meta'
import { useKindText } from '../text'
import {
  type AccountNames,
  type Choice,
  idsOf,
  type InWorldDate,
  type MapNames,
  type MapTargets,
  textOf,
} from './values'

const NO_MAPS: MapNames = new Map()
const NO_TARGETS: MapTargets = new Map()

function choiceLabel(kind: PageKind, field: FieldMeta, choice: Choice, text: ReturnType<typeof useKindText>) {
  return 'key' in choice ? text.option(kind, field.key, choice.key) : choice.other
}

/** A field's value in read mode (SPEC §6: "empty fields and sections are hidden"). */
export function FieldValue({
  kind,
  field,
  value,
  context,
  accounts,
  maps = NO_MAPS,
  mapTargets = NO_TARGETS,
  isDm = false,
}: {
  kind: PageKind
  field: FieldMeta
  value: unknown
  context: RichTextContext
  accounts: AccountNames
  /** Titles for map fields (`PageView.maps`). */
  maps?: MapNames
  /** Where a map field opens each map: on this page's pin or area there (`mapTargets`). */
  mapTargets?: MapTargets
  /** The viewer is a DM (not viewing as a player): a map field whose map is gone says so. */
  isDm?: boolean
}) {
  const { i18n } = useTranslation()
  const text = useKindText()
  if (value === undefined || value === null) return null
  switch (field.type) {
    case 'text':
      return <span>{textOf(value)}</span>
    case 'longText':
      return <span className="whitespace-pre-line">{textOf(value)}</span>
    case 'richText':
      return <RichText doc={value} context={context} />
    case 'number':
      return <span>{new Intl.NumberFormat(i18n.language).format(Number(value))}</span>
    case 'select':
      return <span>{choiceLabel(kind, field, value as Choice, text)}</span>
    case 'multiSelect':
      return (
        <span>{(value as Choice[]).map((choice) => choiceLabel(kind, field, choice, text)).join(', ')}</span>
      )
    case 'list':
      return <span>{(value as string[]).join(', ')}</span>
    case 'date':
      return <span>{(value as InWorldDate).display}</span>
    case 'realDate': {
      const day = textOf(value)
      const date = new Date(`${day}T00:00:00`)
      return (
        <time dateTime={day}>
          {Number.isNaN(date.getTime())
            ? day
            : new Intl.DateTimeFormat(i18n.language, { dateStyle: 'long' }).format(date)}
        </time>
      )
    }
    case 'account':
      return <span>{accounts.get(textOf(value)) ?? ''}</span>
    case 'accounts':
      return (
        <span>
          {(value as string[])
            .map((id) => accounts.get(id))
            .filter(Boolean)
            .join(', ')}
        </span>
      )
    case 'maps':
      return <MapsValue ids={idsOf(value)} maps={maps} targets={mapTargets} isDm={isDm} />
  }
}

/**
 * A map field (SPEC §6.2, §6.3; ADR-136): links to its maps in the DM's order, the first being
 * the main map, titled from the page's `maps`. One map reads inline, several as a list. Each link
 * opens the map on this page's own pin or area there, if the viewer can see one. Players only get
 * the maps they can see; a DM whose map is gone sees so.
 */
function MapsValue({
  ids,
  maps,
  targets,
  isDm,
}: {
  ids: string[]
  maps: MapNames
  targets: MapTargets
  isDm: boolean
}) {
  const shown = ids.filter((id) => isDm || maps.has(id))
  if (shown.length === 0) return null
  if (shown.length === 1) return <MapValue id={shown[0] ?? ''} maps={maps} targets={targets} />
  return (
    <ul className="flex flex-col gap-0.5">
      {shown.map((id) => (
        <li key={id}>
          <MapValue id={id} maps={maps} targets={targets} listed />
        </li>
      ))}
    </ul>
  )
}

function MapValue({
  id,
  maps,
  targets,
  listed = false,
}: {
  id: string
  maps: MapNames
  targets: MapTargets
  /** A row of a list, not a link in a line of text: it needs a 24 px target (WCAG 2.5.8). */
  listed?: boolean
}) {
  const { t } = useTranslation('mapViewer')
  const title = maps.get(id)
  if (title === undefined) return <span className="text-muted">{t('field.unavailable')}</span>
  return (
    <Link
      {...mapHref(id, targets.get(id))}
      className={cn(
        'underline underline-offset-2 hover:text-ink',
        listed && 'inline-flex min-h-6 items-center',
      )}
    >
      {title}
    </Link>
  )
}
