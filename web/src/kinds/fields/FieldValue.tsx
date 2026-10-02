import { useTranslation } from 'react-i18next'

import { RichText, type RichTextContext } from '@/components/RichText'

import type { FieldMeta, PageKind } from '../meta'
import { useKindText } from '../text'
import { type AccountNames, type Choice, type InWorldDate, textOf } from './values'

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
}: {
  kind: PageKind
  field: FieldMeta
  value: unknown
  context: RichTextContext
  accounts: AccountNames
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
      // A link to the map (named in the page view's `maps`). Placeholder until maps land.
      return null
  }
}
