import { createFileRoute, useNavigate } from '@tanstack/react-router'
import { z } from '@/lib/zod'

import { AssistantPage } from '@/components/assistant/AssistantPage'

/**
 * The built-in assistant. `?c=` is the open conversation; `?new=1` is a chat not started yet (on
 * phones, where the list and the thread take turns).
 */
export const Route = createFileRoute('/_app/assistant')({
  validateSearch: z.object({ c: z.string().optional(), new: z.literal(1).optional() }),
  component: function AssistantRoute() {
    const { c, new: isNew } = Route.useSearch()
    const navigate = useNavigate({ from: Route.fullPath })
    return (
      <AssistantPage
        conversationId={c}
        composing={isNew === 1}
        onNavigate={(to) =>
          void navigate({
            search: to.c ? { c: to.c } : to.composing ? { new: 1 } : {},
            replace: false,
          })
        }
      />
    )
  },
})
