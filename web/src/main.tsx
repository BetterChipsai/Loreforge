// Must run before any schema is used (CSP forbids eval).
import './lib/zod'
// Weight + optical-size axes (docs/DESIGN.md: optical sizing for long-form reading).
import '@fontsource-variable/source-serif-4/opsz.css'
import '@fontsource/ibm-plex-sans/400.css'
import '@fontsource/ibm-plex-sans/500.css'
import '@fontsource/ibm-plex-sans/600.css'
import '@fontsource/ibm-plex-mono/400.css'
import './styles/index.css'
import './i18n'

import { QueryClientProvider } from '@tanstack/react-query'
import { RouterProvider } from '@tanstack/react-router'
import { setNonce } from 'get-nonce'
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'

import { endSession, startSession } from './api/session'
import { watchIdentity } from './app/identity'
import { queryClient, setSessionEndedHandler } from './app/queryClient'
import { router } from './app/router'
import { readCspNonce } from './lib/nonce'

// Libraries that insert <style> elements (Radix scroll lock) must use the per-request nonce,
// because the CSP only allows styles from our origin or carrying that nonce (ADR-032).
const nonce = readCspNonce()
if (nonce) setNonce(nonce)

// When the server says the session is gone (expired, signed out elsewhere, account deactivated),
// drop everything cached for it and go to the sign-in page.
const sessionEnded = () => {
  endSession(queryClient)
  const here = router.state.location.href
  if (!router.state.location.pathname.startsWith('/login')) {
    void router.navigate({ to: '/login', search: { redirect: here } })
  }
}
setSessionEndedHandler(sessionEnded)
// The same when only a background refetch of `me` notices; and when another tab signed in as
// someone else, start over as that account.
watchIdentity(queryClient, {
  onSignedOut: sessionEnded,
  onSwitched: (me) => {
    startSession(queryClient, me)
    void router.navigate({ to: '/' })
  },
})

const root = document.getElementById('root')
if (!root) throw new Error('Missing #root element')

createRoot(root).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>
  </StrictMode>,
)
