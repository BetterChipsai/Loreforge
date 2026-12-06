import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { Tabs } from 'radix-ui'
import { useState } from 'react'
import { useTranslation } from 'react-i18next'

import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

import { ragModuleQuery, ragStatusQuery } from './api/client'
import { AskPanel } from './AskPanel'
import { LibraryPanel } from './LibraryPanel'
import { type LookupTarget, LookupPanel } from './LookupPanel'
import { StatusCard } from './StatusCard'

const TABS = ['ask', 'lookup', 'library'] as const
type Tab = (typeof TABS)[number]
const isTab = (value: string): value is Tab => (TABS as readonly string[]).includes(value)

const tabClass =
  'min-h-8 rounded-t-sm border-b-2 border-transparent px-3 py-1.5 text-sm text-muted hover:text-ink data-[state=active]:border-verdigris data-[state=active]:font-medium data-[state=active]:text-ink'

/**
 * Sourcebooks: the status of the library, then Ask (a conversation), Look up (entries verbatim)
 * and Library (stats, the Foundry export, uploads). The tabs stay mounted, so a conversation or an
 * upload carries on while another tab is open.
 */
export default function RagPage() {
  const { t } = useTranslation('rag')
  useDocumentTitle(t('name'))
  const scope = useViewerScope()
  const module = useQuery(ragModuleQuery(scope))
  // Switched off (ADR-147), the module's routes answer 404: nothing to ask until it is on again.
  const on = module.data?.enabled ?? false
  const status = useQuery({ ...ragStatusQuery(scope), enabled: on })
  const [tab, setTab] = useState<Tab>('ask')
  const [target, setTarget] = useState<LookupTarget | null>(null)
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
      {on && data?.configured && data.reachable ? (
        <Tabs.Root value={tab} onValueChange={(value) => isTab(value) && setTab(value)}>
          <Tabs.List aria-label={t('tabs.label')} className="flex flex-wrap gap-1 border-b border-line">
            {TABS.map((key) => (
              <Tabs.Trigger key={key} value={key} className={tabClass}>
                {t(`tabs.${key}`)}
              </Tabs.Trigger>
            ))}
          </Tabs.List>
          <Tabs.Content value="ask" forceMount hidden={tab !== 'ask'} className="pt-4">
            <AskPanel ready={ready} onViewEntry={viewEntry} />
          </Tabs.Content>
          <Tabs.Content value="lookup" forceMount hidden={tab !== 'lookup'} className="pt-4">
            <LookupPanel ready={ready} target={target} onTarget={setTarget} />
          </Tabs.Content>
          <Tabs.Content value="library" forceMount hidden={tab !== 'library'} className="pt-4">
            <LibraryPanel status={data} />
          </Tabs.Content>
        </Tabs.Root>
      ) : null}
    </div>
  )
}
