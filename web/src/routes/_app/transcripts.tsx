import { createFileRoute, redirect, useNavigate } from '@tanstack/react-router'
import { lazy, Suspense } from 'react'

import { useViewerScope } from '@/api/viewer'
import { ViewingAsNotice } from '@/components/ViewingAsNotice'
import { z } from '@/lib/zod'

const TranscriptList = lazy(() =>
  import('@/components/transcripts/TranscriptList').then((module) => ({ default: module.TranscriptList })),
)
const TranscriptPage = lazy(() =>
  import('@/components/transcripts/TranscriptPage').then((module) => ({ default: module.TranscriptPage })),
)

/**
 * Transcripts of sessions (ADR-164), for DMs in their own view: the server gives them to no one
 * else. `?t=` is the open transcript; `?new=1` the form for a new one, for the session log `?page=`.
 */
export const Route = createFileRoute('/_app/transcripts')({
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  validateSearch: z.object({
    t: z.string().optional(),
    new: z.literal(1).optional(),
    page: z.string().optional(),
  }),
  component: TranscriptsRoute,
})

function TranscriptsRoute() {
  const scope = useViewerScope()
  const { t: id, new: creating, page } = Route.useSearch()
  const navigate = useNavigate({ from: Route.fullPath })
  if (scope.viewingAs) return <ViewingAsNotice />
  return (
    <Suspense fallback={null}>
      {id ? (
        <TranscriptPage key={id} id={id} onDeleted={() => void navigate({ search: {}, replace: true })} />
      ) : (
        <TranscriptList
          creating={creating === 1}
          page={page}
          onCreate={() => void navigate({ search: { new: 1 } })}
          onCancel={() => void navigate({ search: {}, replace: true })}
          onCreated={(created) => void navigate({ search: { t: created }, replace: true })}
        />
      )}
    </Suspense>
  )
}
