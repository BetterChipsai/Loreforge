import { MessageSquarePlus, Trash2 } from 'lucide-react'
import { useTranslation } from 'react-i18next'

import type { Conversation } from '@/api/assistant'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/cn'

/** The owner's chats in this view, newest first. */
export function ConversationList({
  items,
  currentId,
  onOpen,
  onNew,
  onDelete,
}: {
  items: Conversation[]
  currentId: string | undefined
  onOpen: (id: string) => void
  onNew: () => void
  onDelete: (conversation: Conversation) => void
}) {
  const { t } = useTranslation('assistant')
  return (
    <nav aria-label={t('conversations')} className="flex flex-col gap-2">
      <Button size="sm" onClick={onNew} className="self-start">
        <MessageSquarePlus aria-hidden />
        {t('newChat')}
      </Button>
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
