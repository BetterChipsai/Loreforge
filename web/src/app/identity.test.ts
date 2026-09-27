import { QueryClient } from '@tanstack/react-query'
import { describe, expect, it, vi } from 'vitest'

import { type Me, meQueryOptions } from '@/api/session'

import { watchIdentity } from './identity'

const alice: Me = { id: 'a', username: 'alice', displayName: 'Alice', role: 'dm' }
const bob: Me = { id: 'b', username: 'bob', displayName: 'Bob', role: 'player' }

function setup(initial: Me | null) {
  const queryClient = new QueryClient()
  queryClient.setQueryData(meQueryOptions.queryKey, initial)
  const onSignedOut = vi.fn()
  const onSwitched = vi.fn()
  watchIdentity(queryClient, { onSignedOut, onSwitched })
  const refetch = (me: Me | null) =>
    queryClient.fetchQuery({ queryKey: meQueryOptions.queryKey, queryFn: () => me, staleTime: 0 })
  return { queryClient, onSignedOut, onSwitched, refetch }
}

describe('watchIdentity', () => {
  it('reports a session that ended in the background', async () => {
    const { onSignedOut, onSwitched, refetch } = setup(alice)
    await refetch(null)
    expect(onSignedOut).toHaveBeenCalledOnce()
    expect(onSwitched).not.toHaveBeenCalled()
  })

  it('reports a switch to another account', async () => {
    const { onSwitched, refetch } = setup(alice)
    await refetch(bob)
    expect(onSwitched).toHaveBeenCalledWith(bob)
  })

  it('ignores refetches of the same account and sign-ins from signed out', async () => {
    const { onSignedOut, onSwitched, refetch } = setup(null)
    await refetch(alice)
    await refetch(alice)
    expect(onSignedOut).not.toHaveBeenCalled()
    expect(onSwitched).not.toHaveBeenCalled()
  })

  it('ignores identities written directly by sign-in and sign-out', () => {
    const { queryClient, onSignedOut, onSwitched } = setup(alice)
    queryClient.setQueryData(meQueryOptions.queryKey, null)
    queryClient.setQueryData(meQueryOptions.queryKey, bob)
    expect(onSignedOut).not.toHaveBeenCalled()
    expect(onSwitched).not.toHaveBeenCalled()
  })
})
