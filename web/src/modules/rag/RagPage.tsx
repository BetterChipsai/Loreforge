import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Tabs } from 'radix-ui'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { chatStatusQuery } from '@/api/assistant'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

import { ragModuleQuery, type RagStatus, ragStatusQuery } from './api/client'
import { AskPanel } from './AskPanel'
import { LibraryPanel } from './LibraryPanel'
import { type LookupTarget, LookupPanel } from './LookupPanel'
import { StatusCard } from './StatusCard'

const TABS = ['ask', 'lookup', 'library'] as const
const HIDDEN_ASK_TABS = ['lookup', 'library'] as const
type Tab = (typeof TABS)[number]
const isTab = (value: string): value is Tab => (TABS as readonly string[]).includes(value)

const tabClass =
  'min-h-8 rounded-t-sm border-b-2 border-transparent px-3 py-1.5 text-sm text-muted hover:text-ink data-[state=active]:border-verdigris data-[state=active]:font-medium data-[state=active]:text-ink'

/**
 * Sourcebooks: the status of the library, then Ask (a conversation), Look up (entries verbatim)
 * and Library (stats, the Foundry export, uploads). The tabs stay mounted, so a conversation or an
 * upload carries on while another tab is open.
 */
export default function RagPage({ entity, q }: { entity?: string | undefined; q?: string | undefined }) {
  const { t } = useTranslation('rag')
  useDocumentTitle(t('name'))
  const scope = useViewerScope()
  const module = useQuery(ragModuleQuery(scope))
  // Switched off (ADR-147), the module's routes answer 404: nothing to ask until it is on again.
  const on = module.data?.enabled ?? false
  const status = useQuery({ ...ragStatusQuery(scope), enabled: on })
  const [tab, setTab] = useState<Tab>(entity || q ? 'lookup' : 'ask')
  const [target, setTarget] = useState<LookupTarget | null>(
    entity ? { kind: 'entity', id: entity } : q ? { kind: 'query', q } : null,
  )
  // The route can change the entry or the name while the page stays mounted: Look up follows it.
  const key = entity ?? q
  const [seen, setSeen] = useState(key)
  if (key !== seen) {
    setSeen(key)
    if (entity) setTarget({ kind: 'entity', id: entity })
    else if (q) setTarget({ kind: 'query', q })
    if (key) setTab('lookup')
  }
  const data = status.data
  const ready = data?.ready ?? false

  const viewEntry = (id: string) => {
    setTarget({ kind: 'entity', id })
    setTab('lookup')
  }

  return (
    <div className="flex max-w-4xl flex-col gap-6">
      <div className="flex flex-col gap-2">
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('name')}</h1>
        <p className="max-w-[68ch] text-muted">{t('intro')}</p>
      </div>
      {module.data && !on ? (
        <Alert>
          <span className="font-medium">{t('off.title')}</span> {t('off.body')}{' '}
          <Link to="/admin/modules" className="underline underline-offset-2">
            {t('off.link')}
          </Link>
        </Alert>
      ) : (
        <StatusCard status={status} />
      )}
      {on && data?.configured && data.reachable && !data.outdated ? (
        <Workbench
          status={data}
          ready={ready}
          tab={tab}
          onTab={setTab}
          target={target}
          onTarget={setTarget}
          onViewEntry={viewEntry}
        />
      ) : null}
    </div>
  )
}

/**
 * The tabs. While the Assistant is available to the DM it answers rules questions in its own chat
 * (ADR-154), so the Ask tab goes and a line points there; the tab stays until the status is known
 * and whenever the Assistant isn't set up, can't be asked, or (the cloud model, ADR-155) is kept from
 * the books: `rulebooksWithheld`.
 */
function Workbench({
  status,
  ready,
  tab,
  onTab,
  target,
  onTarget,
  onViewEntry,
}: {
  status: RagStatus
  ready: boolean
  tab: Tab
  onTab: (tab: Tab) => void
  target: LookupTarget | null
  onTarget: (target: LookupTarget | null) => void
  onViewEntry: (id: string) => void
}) {
  const { t } = useTranslation('rag')
  const scope = useViewerScope()
  const assistant = useQuery(chatStatusQuery(scope))
  // Once the Ask tab has been drawn it stays for the page's life: a later refetch that finds the
  // Assistant available must not unmount the panel and drop a running answer.
  const [askShown, setAskShown] = useState(false)
  // Nothing is drawn until the answer is in, so the Ask tab never shows and then goes.
  if (assistant.isPending) return null
  // With the cloud model on and rulebook text withheld, the Assistant can't read the books: the tab stays.
  const askHidden = assistant.data?.available === true && !assistant.data.rulebooksWithheld && !askShown
  if (!askHidden && !askShown) setAskShown(true)
  const tabs = askHidden ? HIDDEN_ASK_TABS : TABS
  const shown = tab === 'ask' && askHidden ? 'lookup' : tab
  return (
    <>
      {askHidden ? (
        <p className="text-sm text-muted">
          {t('askInAssistant.text')}{' '}
          <Link to="/assistant" search={{ new: 1 }} className="underline underline-offset-2">
            {t('askInAssistant.link')}
          </Link>
        </p>
      ) : null}
      <Tabs.Root value={shown} onValueChange={(value) => isTab(value) && onTab(value)}>
        <Tabs.List aria-label={t('tabs.label')} className="flex flex-wrap gap-1 border-b border-line">
          {tabs.map((key) => (
            <Tabs.Trigger key={key} value={key} className={tabClass}>
              {t(`tabs.${key}`)}
            </Tabs.Trigger>
          ))}
        </Tabs.List>
        {askHidden ? null : (
          <Tabs.Content value="ask" forceMount hidden={shown !== 'ask'} className="pt-4">
            <AskPanel ready={ready} onViewEntry={onViewEntry} />
          </Tabs.Content>
        )}
        <Tabs.Content value="lookup" forceMount hidden={shown !== 'lookup'} className="pt-4">
          <LookupPanel ready={ready} target={target} onTarget={onTarget} />
        </Tabs.Content>
        <Tabs.Content value="library" forceMount hidden={shown !== 'library'} className="pt-4">
          <LibraryPanel status={status} />
        </Tabs.Content>
      </Tabs.Root>
    </>
  )
}
