import { X } from 'lucide-react'
import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import type { Audience } from '@/api/content'
import { type MapView, type PinView, updatePins } from '@/api/maps'
import type { User } from '@/api/users'
import { RevealActions } from '@/components/RevealActions'
import { Button } from '@/components/ui/button'

import { sharedAudience } from './editorModel'
import type { MapWrite } from './writes'

/**
 * Bulk changes to the selected pins (SPEC §8): move them into a group (or out of every group), or
 * reveal them to all players or to chosen ones. One request changes them all.
 */
export function BulkPanel({
  map,
  pins,
  players,
  write,
  onClear,
}: {
  map: MapView
  pins: PinView[]
  players: User[]
  write: MapWrite
  onClear: () => void
}) {
  const { t } = useTranslation('mapEditor')
  const ids = { heading: useId(), group: useId() }
  const [groupId, setGroupId] = useState('')
  const [pending, setPending] = useState(false)
  const pinIds = pins.map((pin) => pin.id)
  const count = pins.length

  const run = async (body: { groupId: string | null } | { audience: Audience }, done: string) => {
    setPending(true)
    await write(
      () => updatePins(map.id, { pinIds, ...body }),
      (reply) => reply,
      done,
    )
    setPending(false)
  }

  return (
    <section
      aria-labelledby={ids.heading}
      className="flex flex-col gap-4 rounded-sm border border-line-strong bg-surface p-3"
    >
      <div className="flex items-center justify-between gap-2">
        <h2 id={ids.heading} className="text-sm font-medium">
          {t('bulk.heading', { count })}
        </h2>
        <Button variant="ghost" size="sm" onClick={onClear}>
          <X aria-hidden />
          {t('bulk.clear')}
        </Button>
      </div>
      <div className="flex flex-wrap items-end gap-2">
        <div className="flex min-w-0 flex-1 flex-col gap-1.5">
          <label htmlFor={ids.group} className="text-sm font-medium">
            {t('bulk.group')}
          </label>
          <select
            id={ids.group}
            className="h-10 rounded-sm border border-control-border bg-surface px-2 text-sm"
            value={groupId}
            onChange={(event) => setGroupId(event.target.value)}
          >
            <option value="">{t('pin.noGroup')}</option>
            {(map.groups ?? []).map((group) => (
              <option key={group.id} value={group.id}>
                {group.name}
              </option>
            ))}
          </select>
        </div>
        <Button
          variant="secondary"
          disabled={pending}
          onClick={() => void run({ groupId: groupId || null }, t('status.bulkMoved', { count }))}
        >
          {t('bulk.move')}
        </Button>
      </div>
      <div className="flex flex-col gap-1.5">
        <p className="text-sm font-medium">{t('bulk.reveal')}</p>
        <RevealActions
          audience={sharedAudience(pins)}
          effective={undefined}
          players={players}
          pending={pending}
          legend={t('bulk.whoSees')}
          onReveal={(audience) => void run({ audience }, t('status.bulkAudience', { count }))}
        />
      </div>
    </section>
  )
}
