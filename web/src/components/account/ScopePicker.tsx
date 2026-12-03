import { useTranslation } from 'react-i18next'

import type { AgentWriteScope } from '@/api/agents'

const WRITE_SCOPES: readonly AgentWriteScope[] = ['write', 'publish']

/**
 * What an agent may do: `read` is always on, and a DM may add `write` and `publish` (publishing
 * includes writing, so that box is held on and locked with it). Players see only `read`.
 * Nothing but `read` is ticked unless the person ticks it, even when an app asks for more.
 */
export function ScopePicker({
  legend,
  isDm,
  value,
  onChange,
  requested = [],
  hint,
}: {
  legend: string
  isDm: boolean
  value: AgentWriteScope[]
  onChange: (next: AgentWriteScope[]) => void
  /** Scopes an app asked for: tagged, but never ticked for the person. */
  requested?: readonly string[]
  /** Replaces the DM's hint under the boxes. */
  hint?: string
}) {
  const { t } = useTranslation()
  return (
    <fieldset className="flex flex-col gap-2">
      <legend className="text-sm font-medium">{legend}</legend>
      <label className="flex items-start gap-2 text-sm">
        <input type="checkbox" className="mt-1" checked disabled readOnly />
        <span>
          {t('account.agents.scopeOption.read')}
          {requested.includes('read') ? <RequestedTag /> : null}
        </span>
      </label>
      {isDm
        ? WRITE_SCOPES.map((scope) => {
            const forced = scope === 'write' && value.includes('publish')
            return (
              <label key={scope} className="flex items-start gap-2 text-sm">
                <input
                  type="checkbox"
                  name={`scope-${scope}`}
                  className="mt-1"
                  checked={value.includes(scope) || forced}
                  disabled={forced}
                  onChange={(event) =>
                    onChange(
                      event.target.checked ? [...value, scope] : value.filter((held) => held !== scope),
                    )
                  }
                />
                <span>
                  {t(`account.agents.scopeOption.${scope}`)}
                  {requested.includes(scope) ? <RequestedTag /> : null}
                </span>
              </label>
            )
          })
        : null}
      {isDm ? <p className="text-sm text-muted">{hint ?? t('account.agents.scopesHint')}</p> : null}
    </fieldset>
  )
}

function RequestedTag() {
  const { t } = useTranslation()
  return (
    <span className="ml-2 rounded-sm border border-line-strong px-1.5 py-0.5 text-xs text-muted">
      {t('oauth.requested')}
    </span>
  )
}
