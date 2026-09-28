import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'

import { type PageLink, type PageView, pageHref } from '@/api/content'

import { familyOf } from './relations/select'
import { useKindText } from './text'

function PageLinks({ pages }: { pages: readonly PageLink[] }) {
  return (
    <ul className="mt-1 flex flex-col gap-1">
      {pages.map((page) => (
        <li key={page.id}>
          <Link {...pageHref(page)} className="font-serif text-read hover:underline">
            {page.title}
          </Link>
        </li>
      ))}
    </ul>
  )
}

/**
 * Lists derived from what the viewer can see (SPEC §6): family for characters, characters here
 * for regions and sites (including places below), and the session logs a page appears in.
 */
export function DerivedLists({ page }: { page: PageView }) {
  const { t } = useTranslation()
  const text = useKindText()
  const derived = page.derived
  const family = page.kind === 'character' ? familyOf(page.relations ?? []) : undefined
  const familyGroups = family
    ? (
        [
          ['parents', family.parents],
          ['children', family.children],
          ['siblings', family.siblings],
          ['spouses', family.spouses],
        ] as const
      ).filter(([, pages]) => pages.length)
    : []
  return (
    <>
      {familyGroups.length ? (
        <section aria-labelledby="page-family" className="mt-10 border-t border-line pt-4">
          <h2 id="page-family" className="text-sm font-medium text-muted">
            {t('derived.family')}
          </h2>
          <div className="mt-2 grid gap-4 sm:grid-cols-2">
            {familyGroups.map(([key, pages]) => (
              <div key={key}>
                <h3 className="text-xs font-medium text-muted">{t(`derived.${key}`)}</h3>
                <PageLinks pages={pages} />
              </div>
            ))}
          </div>
        </section>
      ) : null}
      {derived?.residents?.length ? (
        <section aria-labelledby="page-residents" className="mt-10 border-t border-line pt-4">
          <h2 id="page-residents" className="text-sm font-medium text-muted">
            {page.kind === 'region' ? t('derived.notableCharacters') : t('derived.charactersHere')}
          </h2>
          <ul className="mt-2 flex flex-col gap-1">
            {derived.residents.map((resident) => (
              <li key={`${resident.character.id}:${resident.place.id}`} className="text-sm">
                <Link {...pageHref(resident.character)} className="font-serif text-read hover:underline">
                  {resident.character.title}
                </Link>{' '}
                <span className="text-muted">
                  {resident.kinds.map((kind) => text.resident(kind)).join(', ')}
                  {resident.place.id !== page.id ? (
                    <>
                      {' · '}
                      <Link {...pageHref(resident.place)} className="hover:underline">
                        {resident.place.title}
                      </Link>
                    </>
                  ) : null}
                </span>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      {page.kind === 'sessionLog' && page.mentions?.length ? (
        // SPEC §6.4: the pages this session mentions that the viewer can see.
        <section aria-labelledby="page-mentioned" className="mt-10 border-t border-line pt-4">
          <h2 id="page-mentioned" className="text-sm font-medium text-muted">
            {t('derived.mentioned')}
          </h2>
          <PageLinks pages={page.mentions} />
        </section>
      ) : null}
      {derived?.sessions?.length ? (
        <section aria-labelledby="page-sessions" className="mt-10 border-t border-line pt-4">
          <h2 id="page-sessions" className="text-sm font-medium text-muted">
            {t('derived.sessions')}
          </h2>
          <ul className="mt-2 flex flex-col gap-1">
            {derived.sessions.map((session) => (
              <li key={session.page.id}>
                <Link {...pageHref(session.page)} className="font-serif text-read hover:underline">
                  {session.number !== undefined && session.number !== null
                    ? t('derived.sessionNumbered', { number: session.number, title: session.page.title })
                    : session.page.title}
                </Link>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
    </>
  )
}
