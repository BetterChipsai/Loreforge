import { useTranslation } from 'react-i18next'

import type { TranscriptSummary } from '@/api/transcripts'

/** How far a transcript is, in a few words. */
export function useStatusText(): (transcript: TranscriptSummary) => string {
  const { t } = useTranslation('transcripts')
  return ({ status, recordings }) => {
    const count = recordings.length
    switch (status) {
      case 'empty':
        return t('status.empty')
      case 'working': {
        const done = recordings.filter(({ status }) => status === 'done' || status === 'failed').length
        return t('status.working', { done, count })
      }
      case 'failed':
        return t('status.failed', { count: recordings.filter(({ status }) => status === 'failed').length })
      case 'done':
        return t('status.done', { count })
    }
  }
}
