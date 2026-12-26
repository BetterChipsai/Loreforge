import { MessageSquarePlus, ScanSearch, Trash2 } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import type { Conversation } from '@/api/assistant'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/cn'

/**
 * The owner's chats in this view, newest first. A DM in their own view also gets the Plothole
 * finder's button (`onPlotHoles`, ADR-162).
 */
export function ConversationList({
  items,
  currentId,
  onOpen,
  onNew,
  onDelete,
  onPlotHoles,
  plotHolesOpen = false,
}: {
  items: Conversation[]
  currentId: string | undefined
  onOpen: (id: string) => void
  onNew: () => void
  onDelete: (conversation: Conversation) => void
  onPlotHoles?: (() => void) | undefined
  plotHolesOpen?: boolean
}) {
  const { t } = useTranslation('assistant')
  return (
    <nav aria-label={t('conversations')} className="flex flex-col gap-2">
      <div className="flex flex-wrap gap-2">
        <Button size="sm" onClick={onNew}>
          <MessageSquarePlus aria-hidden />
          {t('newChat')}
        </Button>
        {onPlotHoles ? (
          <Button
            size="sm"
            onClick={onPlotHoles}
            aria-current={plotHolesOpen ? 'page' : undefined}
            className={cn(plotHolesOpen && 'border-ink bg-ink/6 hover:bg-ink/6')}
          >
            <ScanSearch aria-hidden />
            {t('plotHoles.button')}
          </Button>
        ) : null}
      </div>
      {items.length === 0 ? (
        <p className="text-sm text-muted">{t('noConversations')}</p>
      ) : (
        <ul className="flex flex-col gap-1">
          {items.map((item) => {
            const title = item.title || t('untitled')
            return (
              <li key={item.id} className="flex items-center gap-1">
                <button
                  type="button"
                  aria-current={item.id === currentId ? 'page' : undefined}
                  onClick={() => onOpen(item.id)}
                  className={cn(
                    'min-w-0 flex-1 truncate rounded-sm px-2 py-2 text-left text-sm hover:bg-ink/6',
                    item.id === currentId && 'bg-ink/6 font-medium',
                  )}
                >
                  {title}
                </button>
                <Button
                  variant="ghost"
                  size="icon"
                  className="size-9"
                  aria-label={t('deleteChat', { title })}
                  onClick={() => onDelete(item)}
                >
                  <Trash2 aria-hidden />
                </Button>
              </li>
            )
          })}
        </ul>
      )}
    </nav>
  )
}
