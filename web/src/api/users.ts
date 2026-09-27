import { queryOptions, useQuery } from '@tanstack/react-query'
import { useMemo } from 'react'

import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'

export type User = components['schemas']['UserAdminView']

/** Every account (DM only). */
export const usersQuery = queryOptions({
  queryKey: ['users'],
  queryFn: () => unwrap(fetchClient.GET('/api/v1/users')),
})

/** Player accounts and a name lookup, for audience controls and chips. Empty for players. */
export function usePlayers(enabled: boolean): { players: User[]; names: Map<string, string> } {
  const { data } = useQuery({ ...usersQuery, enabled })
  return useMemo(() => {
    const players = (data ?? []).filter((user) => user.role === 'player')
    return { players, names: new Map(players.map((user) => [user.id, user.displayName])) }
  }, [data])
}
