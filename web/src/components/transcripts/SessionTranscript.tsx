import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { AudioLines } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import { transcriptsQuery } from '@/api/transcripts'
import { useViewerScope } from '@/api/viewer'
import { Button } from '@/components/ui/button'

/** A DM's tool on a session log: opens its transcript, or starts one while the module is there. */
export function SessionTranscript({ pageId }: { pageId: string }) {
  const { t } = useTranslation('transcripts')
  const scope = useViewerScope()
  const all = useQuery({ ...transcriptsQuery(scope), enabled: scope.isDm }).data
  const existing = all?.transcripts.find((transcript) => transcript.page?.id === pageId)
  if (!existing && all?.module.state !== 'ready') return null
  return (
    <Button asChild variant="secondary" size="sm">
      <Link to="/transcripts" search={existing ? { t: existing.id } : { new: 1, page: pageId }}>
        <AudioLines aria-hidden />
        {existing ? t('page.open') : t('page.add')}
      </Link>
    </Button>
  )
}
