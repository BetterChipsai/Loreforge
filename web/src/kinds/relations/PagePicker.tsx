import { useQuery } from '@tanstack/react-query'
import { useEffect, useId, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { searchQuery } from '@/api/content'
import { useViewerScope } from '@/api/viewer'
import { Input } from '@/components/ui/input'
import { cn } from '@/lib/cn'

import type { PageKind } from '../meta'
import { useKindText } from '../text'

export interface PickedPage {
  id: string
  title: string
  kind: PageKind
}

/**
 * Finds a page by title among those the viewer can see (the same viewer-filtered search as the
 * mention picker), limited to the kinds a relation allows.
 */
export function PagePicker({
  label,
  kinds,
  exclude,
  value,
  onChange,
}: {
  label: string
  /** Allowed kinds; `undefined` allows any. */
  kinds: readonly PageKind[] | undefined
  exclude: string
  value: PickedPage | undefined
  onChange: (page: PickedPage | undefined) => void
}) {
  const { t } = useTranslation()
  const text = useKindText()
  const scope = useViewerScope()
  const id = useId()
  const [query, setQuery] = useState('')
  const hits = useQuery({ ...searchQuery(scope, query.trim(), null), enabled: query.trim().length > 0 })
  const allowed = (hits.data ?? []).filter(
    (hit) => hit.id !== exclude && (kinds === undefined || kinds.includes(hit.kind)),
  )
  // Picking a page, or choosing another, unmounts the focused button: move focus to what replaces it.
  const changeButton = useRef<HTMLButtonElement>(null)
  const input = useRef<HTMLInputElement>(null)
  const focusNext = useRef<'change' | 'search' | null>(null)
  useEffect(() => {
    const next = focusNext.current
    if (!next) return
    focusNext.current = null
    if (next === 'change') changeButton.current?.focus()
    else input.current?.focus()
  })
  if (value) {
    return (
      <div className="flex flex-col gap-1">
        <span className="text-sm font-medium">{label}</span>
        <div className="flex items-center justify-between gap-2 rounded-sm border border-line px-2 py-1.5 text-sm">
          <span>
            {value.title} <span className="text-muted">· {text.kindName(value.kind)}</span>
          </span>
          <button
            ref={changeButton}
            type="button"
            className="text-sm underline"
            onClick={() => {
              focusNext.current = 'search'
              onChange(undefined)
            }}
          >
            {t('relation.change')}
          </button>
        </div>
      </div>
    )
  }
  return (
    <div className="flex flex-col gap-1">
      <label htmlFor={id} className="text-sm font-medium">
        {label}
      </label>
      <Input
        ref={input}
        id={id}
        value={query}
        placeholder={t('relation.searchPlaceholder')}
        onChange={(event) => setQuery(event.target.value)}
      />
      {query.trim() ? (
        <ul aria-label={label} className="flex max-h-48 flex-col overflow-y-auto">
          {allowed.length === 0 ? (
            <li className="px-2 py-1.5 text-sm text-muted">{t('relation.noPages')}</li>
          ) : (
            allowed.map((hit) => (
              <li key={hit.id}>
                <button
                  type="button"
                  className={cn('w-full rounded-sm px-2 py-1.5 text-left text-sm hover:bg-ink/6')}
                  onClick={() => {
                    focusNext.current = 'change'
                    onChange({ id: hit.id, title: hit.title, kind: hit.kind })
                  }}
                >
                  {hit.title} <span className="text-muted">· {text.kindName(hit.kind)}</span>
                </button>
              </li>
            ))
          )}
        </ul>
      ) : null}
    </div>
  )
}
