import { MutationCache, QueryCache, QueryClient } from '@tanstack/react-query'

import { ApiRequestError } from '@/api/client'

let onSessionEnded: () => void = () => undefined

/** Registers what happens when the server reports that the session is gone (set in main.tsx). */
export function setSessionEndedHandler(handler: () => void): void {
  onSessionEnded = handler
}

function handleError(error: unknown): void {
  // Only an ended session counts; a failed sign-in (invalid_credentials) is a normal form error.
  if (error instanceof ApiRequestError && error.code === 'unauthenticated') onSessionEnded()
}

export const queryClient = new QueryClient({
  queryCache: new QueryCache({ onError: handleError }),
  mutationCache: new MutationCache({ onError: handleError }),
  defaultOptions: {
    queries: {
      staleTime: 30_000,
      // Retry once on network or server errors, never on client errors (4xx).
      retry: (failureCount, error) =>
        failureCount < 1 && !(error instanceof ApiRequestError && error.status >= 400 && error.status < 500),
      refetchOnWindowFocus: true,
    },
  },
})
