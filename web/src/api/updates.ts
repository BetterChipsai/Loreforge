import { queryOptions } from '@tanstack/react-query'

import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'
import type { ViewerScope } from './viewer'

/** What DMs see of updates (ADR-139, ADR-141). */
export type UpdateStatus = components['schemas']['UpdateStatusView']
export type UpdateJob = components['schemas']['UpdateJobView']
export type UpdateJobStep = components['schemas']['UpdateJobStep']
export type UpdateResult = components['schemas']['UpdateResultView']
export type UpdateAvailable = components['schemas']['UpdateAvailableView']
export type UpdateCheckOutcome = components['schemas']['UpdateCheckOutcome']

/** The steps of an install, in the order it takes them. */
export const UPDATE_STEPS: readonly UpdateJobStep[] = [
  'check',
  'download',
  'verify',
  'test',
  'backup',
  'settle',
  'restart',
]

/**
 * The reasons the server gives for a rollback (`RollbackReason`) and a failed install
 * (`FailReason`), each with its copy in `admin.updates.result.*` (checked against the locales and,
 * in tests/updates.rs, against the server's lists). The view carries them as plain strings.
 */
export const UPDATE_ROLLBACK_REASONS = ['did_not_start', 'unverified', 'exec_failed'] as const
export const UPDATE_FAILURE_REASONS = [
  'interrupted',
  'unavailable',
  'unverified',
  'storage',
  'noexec',
  'baseline',
  'preflight',
  'preflight_timeout',
  'migration_too_long',
  'backup',
  'busy',
  'snapshot_failed',
] as const

/**
 * The update status (DM only), under the viewer it was fetched for (under view-as nothing is). The
 * server reads only what it remembers and never asks GitHub for it, so the sidebar may load it as
 * cheaply as any other query.
 */
export function updateStatusQuery(scope: Pick<ViewerScope, 'key'>) {
  return queryOptions({
    queryKey: ['admin', 'updates', scope.key] as const,
    queryFn: () => unwrap(fetchClient.GET('/api/v1/admin/updates')),
  })
}

export const updateKeys = {
  status: (scope: Pick<ViewerScope, 'key'>) => updateStatusQuery(scope).queryKey,
}

/** Asks GitHub for a newer release; the answer is the status afterwards. */
export function checkForUpdates(): Promise<UpdateStatus> {
  return unwrap(fetchClient.POST('/api/v1/admin/updates/check'))
}

/** Starts installing `version`; the answer is the status with the job that runs. */
export function installUpdate(version: string): Promise<UpdateStatus> {
  return unwrap(fetchClient.POST('/api/v1/admin/updates/install', { body: { version } }))
}
