import { z } from '@/lib/zod'

/**
 * The search of the Sourcebooks page: `entity` opens Look up on that entry (an id as the service
 * gives it), `q` opens Look up on a name. An invalid value is dropped, never an error: the link may
 * come from a stored chat card.
 */
export const sourcebooksSearch = z.object({
  entity: z
    .string()
    .regex(/^[a-z0-9][a-z0-9-]{0,199}$/)
    .optional()
    .catch(undefined),
  q: z.string().trim().min(1).max(200).optional().catch(undefined),
})

export type SourcebooksSearch = z.infer<typeof sourcebooksSearch>
