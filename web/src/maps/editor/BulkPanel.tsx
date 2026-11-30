import { CircleAlert, X } from 'lucide-react'
import { useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import type { Audience } from '@/api/content'
import { type AreaView, type MapView, type PinView, updateAreas, updatePins } from '@/api/maps'
import type { User } from '@/api/users'
import { RevealActions } from '@/components/RevealActions'
import { Button } from '@/components/ui/button'

import { sharedAudience } from './editorModel'
import type { MapWrite } from './writes'

type Change = { groupId: string | null } | { audience: Audience }

/**
 * Bulk changes to the selected pins and areas (SPEC §8): move them into a group (or out of every
 * group), or reveal them to all players or to chosen ones. One request changes all the pins and
 * one all the areas: the pins' first, then, once that went through, the areas'. Should the second
 * be refused, the panel says that the pins changed and the areas didn't.
 */
export function BulkPanel({
  map,
  pins,
  areas,
  players,
  write,
  onClear,
}: {
  map: MapView
  pins: PinView[]
  areas: AreaView[]
  players: User[]
  write: MapWrite
  onClear: () => void
}) {
  const { t } = useTranslation('mapEditor')
  const ids = { heading: useId(), group: useId() }
  const [groupId, setGroupId] = useState('')
  const [pending, setPending] = useState(false)
  const [partial, setPartial] = useState<string | null>(null)
  const pinIds = pins.map((pin) => pin.id)
  const areaIds = areas.map((area) => area.id)
  const counts = {
    pins: t('counts.pins', { count: pins.length }),
    areas: t('counts.areas', { count: areas.length }),
  }
  const mixed = pins.length > 0 && areas.length > 0
  const heading = mixed
    ? t('bulk.headingMixed', counts)
    : areas.length > 0
      ? t('bulk.headingAreas', { count: areas.length })
      : t('bulk.heading', { count: pins.length })

  const done = (kind: 'Moved' | 'Audience') =>
    mixed
      ? t(`status.bulk${kind}Mixed`, counts)
      : areas.length > 0
        ? t(`status.bulk${kind}Areas`, { count: areas.length })
        : t(`status.bulk${kind}`, { count: pins.length })

  const run = async (body: Change, message: string) => {
    setPending(true)
    setPartial(null)
    const changedPins =
      pinIds.length === 0
        ? { ok: true as const }
        : await write(
            () => updatePins(map.id, { pinIds, ...body }),
            (reply) => reply,
            areaIds.length === 0 ? message : undefined,
          )
    if (changedPins.ok && areaIds.length > 0) {
      const changedAreas = await write(
        () => updateAreas(map.id, { areaIds, ...body }),
        (reply) => reply,
        message,
      )
      if (!changedAreas.ok && pinIds.length > 0) {
        setPartial(t('status.bulkAreasFailed', { reason: changedAreas.error.message }))
      }
    }
    setPending(false)
  }

  return (
    <section
      aria-labelledby={ids.heading}
      className="flex flex-col gap-4 rounded-sm border border-line-strong bg-surface p-3"
    >
      <div className="flex items-center justify-between gap-2">
        <h2 id={ids.heading} className="text-sm font-medium">
          {heading}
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
          onClick={() => void run({ groupId: groupId || null }, done('Moved'))}
        >
          {t('bulk.move')}
        </Button>
      </div>
      <div className="flex flex-col gap-1.5">
        <p className="text-sm font-medium">{t('bulk.reveal')}</p>
        <RevealActions
          audience={sharedAudience([...pins, ...areas])}
          effective={undefined}
          players={players}
          pending={pending}
          legend={areas.length > 0 ? t('bulk.whoSeesSelection') : t('bulk.whoSees')}
          onReveal={(audience) => void run({ audience }, done('Audience'))}
        />
      </div>
      {partial ? (
        <p role="alert" className="flex items-start gap-1.5 text-sm text-wax">
          <CircleAlert className="mt-0.5 size-4 shrink-0" aria-hidden />
          {partial}
        </p>
      ) : null}
    </section>
  )
}
