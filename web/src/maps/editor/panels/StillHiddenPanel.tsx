import { Crosshair, Lock } from 'lucide-react'
import { useId } from 'react'
import { useTranslation } from 'react-i18next'

import type { Audience } from '@/api/content'
import { type MapHidden, updateArea, updateLayer, updateMap, updatePin, updatePinGroup } from '@/api/maps'
import { usePlayers } from '@/api/users'
import { useViewerScope } from '@/api/viewer'
import { SealLabel } from '@/components/audience'
import { RevealActions } from '@/components/RevealActions'
import { Button } from '@/components/ui/button'
import { useErrorMessage } from '@/lib/errors'

import type { StillHiddenPanelProps } from './contracts'
import { useMapWrites } from './hooks'
import { InlineError } from './parts'

type HiddenKind = MapHidden['kind']

/** The order the list goes in: from the outermost container inwards. */
const KINDS: HiddenKind[] = ['map', 'layer', 'group', 'pin', 'area', 'secretBlock']

/**
 * The map's "Still hidden" list (SPEC §4): every part not all players can see, by kind, with who
 * can see it now and one-click reveals. A reveal is an ordinary audience change. Parts that only
 * inherit a narrower container aren't listed (the server lists the container instead).
 */
export function StillHiddenPanel({ map, onChanged, onSelectPin, onSelectArea }: StillHiddenPanelProps) {
  const { t } = useTranslation('mapSettings')
  const scope = useViewerScope()
  const { players, names } = usePlayers(scope.isDm)
  const toMessage = useErrorMessage()
  const writes = useMapWrites(onChanged)
  const headingId = useId()
  const items = map.dm?.stillHidden ?? []

  const title = (item: MapHidden): string => {
    switch (item.kind) {
      case 'map':
        return t('stillHidden.thisMap', { title: map.title })
      case 'layer':
        return item.label ?? map.layers?.find((layer) => layer.id === item.id)?.name ?? ''
      case 'group':
        return item.label ?? map.groups?.find((group) => group.id === item.id)?.name ?? ''
      case 'pin':
        return item.label ?? map.pins?.find((pin) => pin.id === item.id)?.label ?? ''
      case 'area':
        return item.label ?? map.areas?.find((area) => area.id === item.id)?.label ?? ''
      case 'secretBlock':
        return item.label ?? t('stillHidden.secretBlock')
    }
  }

  const reveal = (item: MapHidden, audience: Audience) => {
    const write = {
      map: () => updateMap(item.id, { audience }),
      layer: () => updateLayer(item.id, { audience }),
      group: () => updatePinGroup(item.id, { audience }),
      pin: () => updatePin(item.id, { audience }),
      area: () => updateArea(item.id, { audience }),
      secretBlock: null,
    }[item.kind]
    if (write) void writes.run(write, item.id)
  }

  const sections = KINDS.map((kind) => [kind, items.filter((item) => item.kind === kind)] as const).filter(
    ([, list]) => list.length > 0,
  )

  return (
    <section aria-labelledby={headingId} className="flex flex-col gap-3">
      <h2 id={headingId} className="flex items-center gap-2 font-serif text-lg font-semibold">
        <Lock className="size-4 text-wax" aria-hidden />
        {t('stillHidden.title')}
      </h2>
      {items.length === 0 ? (
        <p className="text-sm text-muted">{t('stillHidden.none')}</p>
      ) : (
        <>
          <p className="text-sm text-muted">{t('stillHidden.intro')}</p>
          {sections.map(([kind, list]) => (
            <section key={kind} aria-labelledby={`${headingId}-${kind}`} className="flex flex-col gap-2">
              <h3 id={`${headingId}-${kind}`} className="text-sm font-medium text-muted">
                {t(`stillHidden.kinds.${kind}`)}
              </h3>
              <ul className="flex flex-col gap-2">
                {list.map((item) => {
                  const label = title(item)
                  const failure = writes.failure?.where === item.id ? writes.failure.error : null
                  return (
                    <li key={`${item.kind}:${item.id}`} className="seal text-sm">
                      <p className="font-medium break-words">{label}</p>
                      {item.excerpt ? (
                        <p className="font-serif break-words text-muted">{item.excerpt}</p>
                      ) : null}
                      <SealLabel audience={item.audience} effective={item.effectiveAudience} names={names} />
                      {item.kind === 'secretBlock' ? (
                        <p className="text-muted">{t('stillHidden.secretHint')}</p>
                      ) : item.audience.kind === 'allPlayers' ? (
                        // Only a container can reveal it further; a reveal here would change nothing.
                        <p className="text-muted">{t(`stillHidden.narrowed.${item.kind}`)}</p>
                      ) : (
                        <RevealActions
                          audience={item.audience}
                          effective={item.effectiveAudience}
                          players={players}
                          pending={writes.saving}
                          legend={t('audienceOf', { name: label })}
                          onReveal={(audience) => reveal(item, audience)}
                        />
                      )}
                      {item.kind === 'pin' || item.kind === 'area' ? (
                        <Button
                          variant="ghost"
                          size="sm"
                          aria-label={t('stillHidden.showPinLabel', { label })}
                          onClick={() => (item.kind === 'pin' ? onSelectPin(item.id) : onSelectArea(item.id))}
                        >
                          <Crosshair aria-hidden />
                          {t('stillHidden.showPin')}
                        </Button>
                      ) : null}
                      {failure ? <InlineError>{toMessage(failure).message}</InlineError> : null}
                    </li>
                  )
                })}
              </ul>
            </section>
          ))}
        </>
      )}
    </section>
  )
}
