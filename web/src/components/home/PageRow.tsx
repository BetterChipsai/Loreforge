import { Link } from '@tanstack/react-router'

import { type PageLink, pageHref } from '@/api/content'
import { kindModule } from '@/kinds/registry'
import { useKindText } from '@/kinds/text'
import { useDateTime } from '@/lib/format'

import { useRelativeTime } from './time'

/**
 * One page in a home list: its title (a link), its kind, its universe when the viewer has several,
 * when it changed, and its summary if the list carries one.
 */
export function PageRow({
  page,
  universe,
  changedAt,
  now,
  summary,
}: {
  page: PageLink
  /** Shown only when the viewer sees more than one universe. */
  universe?: string | undefined
  changedAt: string
  /** When the list was fetched: "5 minutes ago" counts from here. */
  now: number
  summary?: string | null | undefined
}) {
  const text = useKindText()
  const ago = useRelativeTime(now)
  const exact = useDateTime()
  const Icon = kindModule(page.kind).icon
  const facts = [text.kindName(page.kind), ...(universe ? [universe] : [])]

  return (
    <li className="flex flex-col gap-1 py-3">
      <Link
        {...pageHref(page)}
        className="inline-flex min-h-6 items-center gap-2 self-start font-serif text-lg font-semibold hover:underline"
      >
        <Icon className="size-4 shrink-0 text-muted" aria-hidden />
        {page.title}
      </Link>
      <p className="text-sm text-muted">
        {facts.join(' · ')} ·{' '}
        <time dateTime={changedAt} title={exact(changedAt)}>
          {ago(changedAt)}
        </time>
      </p>
      {summary ? (
        <p className="line-clamp-2 max-w-[68ch] font-serif text-read text-muted">{summary}</p>
      ) : null}
    </li>
  )
}
