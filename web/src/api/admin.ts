import { queryOptions } from '@tanstack/react-query'

import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'

export type Instance = components['schemas']['InstanceView']

/** The instance's settings, disk use and size (DM only). */
export const instanceQuery = queryOptions({
  queryKey: ['admin', 'instance'],
  queryFn: () => unwrap(fetchClient.GET('/api/v1/admin/instance')),
})

/** Where the browser downloads a backup or the export. Plain links: the files can be large. */
export const BACKUP_URL = '/api/v1/admin/backup'
export const EXPORT_URL = '/api/v1/admin/export'
