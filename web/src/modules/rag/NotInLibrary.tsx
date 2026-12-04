import { SearchX } from 'lucide-react'
import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'

/** What the service said about something the library doesn't hold, marked as such. */
export function NotInLibrary({ children }: { children: ReactNode }) {
  const { t } = useTranslation('rag')
  return (
    <div className="flex flex-col gap-1 rounded-sm border border-line-strong px-3 py-2">
      <p className="flex items-center gap-1.5 text-sm font-medium">
        <SearchX className="size-4 shrink-0 text-muted" aria-hidden />
        {t('chat.notInLibrary')}
      </p>
      {children}
    </div>
  )
}
