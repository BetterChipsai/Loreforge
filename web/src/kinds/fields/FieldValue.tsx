import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import { mapHref } from '@/api/maps'
import { RichText, type RichTextContext } from '@/components/RichText'

import type { FieldMeta, PageKind } from '../meta'
import { useKindText } from '../text'
import { type AccountNames, type Choice, type InWorldDate, type MapNames, textOf } from './values'

const NO_MAPS: MapNames = new Map()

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
  isDm = false,
}: {
  kind: PageKind
  field: FieldMeta
  value: unknown
  context: RichTextContext
  accounts: AccountNames
  /** Titles for map fields (`PageView.maps`). */
  maps?: MapNames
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
    case 'map':
      return <MapValue id={textOf(value)} maps={maps} isDm={isDm} />
  }
}

/**
 * A map field (SPEC §6.2, §6.3 "main map"): a link to the map, titled from the page's `maps`.
 * Players only get the field while they can see the map; a DM whose map is gone sees so.
 */
function MapValue({ id, maps, isDm }: { id: string; maps: MapNames; isDm: boolean }) {
  const { t } = useTranslation('mapViewer')
  const title = maps.get(id)
  if (title === undefined) {
    return isDm ? <span className="text-muted">{t('field.unavailable')}</span> : null
  }
  return (
    <Link {...mapHref(id)} className="underline underline-offset-2 hover:text-ink">
      {title}
    </Link>
  )
}
