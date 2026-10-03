import { useMutation, useQueryClient } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { CheckCheck } from 'lucide-react'
import { useId, useRef } from 'react'
import { useTranslation } from 'react-i18next'

import { type PageLink, pageHref } from '@/api/content'
import type { ViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { kindModule } from '@/kinds/registry'
import { useKindText } from '@/kinds/text'
import { useErrorMessage } from '@/lib/errors'

import { type FeedView, homeKey, markFeedRead, type Recap } from './api'
import { PageRow } from './PageRow'

const sectionTitle = 'font-serif text-xl font-semibold'

/**
 * A player's home (SPEC §7): their character, "Previously on…" and "New for you". A DM viewing as
 * the player sees exactly this, read-only.
 */
export function PlayerHome({
  feed,
  scope,
  showUniverse,
  now,
}: {
  feed: FeedView
  scope: ViewerScope
  showUniverse: boolean
  /** When the home was fetched. */
  now: number
}) {
  return (
    <>
      <YourCharacters characters={feed.yourCharacters ?? []} />
      <PreviouslyOn recap={feed.previouslyOn ?? undefined} />
      <NewForYou feed={feed} scope={scope} showUniverse={showUniverse} now={now} />
    </>
  )
}

/** Character pages the viewer may see whose "played by" names the viewer. */
function YourCharacters({ characters }: { characters: PageLink[] }) {
  const { t } = useTranslation('home')
  const titleId = useId()
  const Icon = kindModule('character').icon
  // The empty state names the field the DM fills in, so the player knows what to ask for.
  const playedBy = useKindText().fieldLabel('character', 'playerAccount')

  return (
    <section aria-labelledby={titleId} className="flex flex-col gap-3">
      <h2 id={titleId} className={sectionTitle}>
        {t('character.title', { count: Math.max(characters.length, 1) })}
      </h2>
      {characters.length > 0 ? (
        <ul className="flex flex-wrap gap-2">
          {characters.map((character) => (
            <li key={character.id}>
              <Link
                {...pageHref(character)}
                className="inline-flex min-h-10 items-center gap-2 rounded-sm border border-line-strong bg-surface px-3 py-1.5 font-serif text-lg font-semibold hover:bg-bg"
              >
                <Icon className="size-4 shrink-0 text-muted" aria-hidden />
                {character.title}
              </Link>
            </li>
          ))}
        </ul>
      ) : (
        <p className="text-muted">{t('character.empty', { field: playedBy })}</p>
      )}
    </section>
  )
}

/** The latest session recap the viewer may see: its number, title and the start of its text. */
function PreviouslyOn({ recap }: { recap: Recap | undefined }) {
  const { t } = useTranslation('home')
  const titleId = useId()

  return (
    <section aria-labelledby={titleId} className="flex flex-col gap-3">
      <h2 id={titleId} className={sectionTitle}>
        {t('recap.title')}
      </h2>
      {recap ? (
        <article className="flex flex-col gap-2">
          <header className="flex flex-col gap-0.5">
            {recap.number != null ? (
              <p className="text-sm text-muted">{t('recap.session', { number: recap.number })}</p>
            ) : null}
            <h3 className="font-serif text-lg font-semibold">
              <Link {...pageHref(recap.page)} className="hover:underline">
                {recap.page.title}
              </Link>
            </h3>
          </header>
          <p className="max-w-[68ch] font-serif text-read">{recap.excerpt}</p>
          <Link
            {...pageHref(recap.page)}
            className="inline-flex min-h-6 items-center self-start text-sm text-verdigris underline underline-offset-4"
          >
            {t('recap.readMore')}
          </Link>
        </article>
      ) : (
        <p className="text-muted">{t('recap.empty')}</p>
      )}
    </section>
  )
}

/**
 * Pages whose visible content changed since the player's feed starts, newest first, with "Mark
 * all read". While a DM views as the player the button stays visible but disabled, since the
 * server rejects it then.
 */
function NewForYou({
  feed,
  scope,
  showUniverse,
  now,
}: {
  feed: FeedView
  scope: ViewerScope
  showUniverse: boolean
  now: number
}) {
  const { t } = useTranslation('home')
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const ids = { title: useId(), note: useId() }
  const heading = useRef<HTMLHeadingElement>(null)
  const readOnly = scope.viewingAs !== null
  const items = feed.newForYou

  const mark = useMutation({
    mutationFn: () => markFeedRead(scope),
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: homeKey(scope) })
      // The button goes away with the list; keep the reader's place at the section.
      heading.current?.focus()
    },
  })

  return (
    <section aria-labelledby={ids.title} className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2">
        <h2 id={ids.title} ref={heading} tabIndex={-1} className={sectionTitle}>
          {t('feed.title')}
        </h2>
        {items.length > 0 ? (
          <Button
            size="sm"
            disabled={readOnly || mark.isPending}
            aria-describedby={readOnly ? ids.note : undefined}
            onClick={() => mark.mutate()}
          >
            <CheckCheck aria-hidden />
            {t('feed.markAllRead')}
          </Button>
        ) : null}
      </div>
      {readOnly && items.length > 0 ? (
        <p id={ids.note} className="text-sm text-muted">
          {t('feed.readOnly')}
        </p>
      ) : null}
      {mark.isError ? <Alert tone="error">{toMessage(mark.error).message}</Alert> : null}
      {mark.isSuccess && items.length === 0 ? <Alert tone="success">{t('feed.marked')}</Alert> : null}
      {items.length > 0 ? (
        <ul className="divide-y divide-line border-y border-line">
          {items.map((item) => (
            <PageRow
              key={item.page.id}
              page={item.page}
              universe={showUniverse ? item.universe.name : undefined}
              changedAt={item.updatedAt}
              now={now}
              summary={item.summary}
            />
          ))}
        </ul>
      ) : (
        <p className="text-muted">{t('feed.empty')}</p>
      )}
      {feed.more ? <p className="text-sm text-muted">{t('feed.more')}</p> : null}
    </section>
  )
}
