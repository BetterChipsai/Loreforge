import { createFileRoute } from '@tanstack/react-router'

import { ConsentView } from '@/components/oauth/ConsentView'

/**
 * `/oauth/authorize`: where an app sends the person to connect it (ADR-151). The search stays
 * unparsed: the server validates the raw query string, so the page forwards it untouched.
 */
export const Route = createFileRoute('/_consent/oauth/authorize')({
  validateSearch: (search: Record<string, unknown>) => search,
  component: Authorize,
})

function Authorize() {
  return <ConsentView query={window.location.search.replace(/^\?/, '')} />
}
