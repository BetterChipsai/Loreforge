import { useQuery } from '@tanstack/react-query'
import { useTranslation } from 'react-i18next'

import { instanceQuery } from '@/api/admin'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { brand } from '@/lib/brand'
import { useBytes } from '@/lib/bytes'
import { useErrorMessage } from '@/lib/errors'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

import { Fact, Facts } from './Facts'

/**
 * Admin → Settings (SPEC §10): read-only facts about the instance. Settings come from the
 * environment, so the page names each variable and says how to change it (ADR-130).
 */
export function SettingsPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('admin.settings.title'))
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const bytes = useBytes()
  const instance = useQuery({ ...instanceQuery, enabled: scope.isDm })
  const info = instance.data
  const storage = info?.storage

  return (
    <div className="flex max-w-3xl flex-col gap-6">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('admin.settings.title')}</h1>
      <p className="max-w-[68ch] text-muted">{t('admin.settings.intro')}</p>
      {instance.isError ? <Alert tone="error">{toMessage(instance.error).message}</Alert> : null}
      {info && storage ? (
        <>
          <Facts title={t('admin.settings.server')}>
            <Fact label={t('admin.settings.version')}>{info.version}</Fact>
            <Fact label={t('admin.settings.publicUrl')}>{info.publicUrl}</Fact>
            <Fact label={t('admin.settings.tls')}>
              {info.tls ? t('admin.settings.tlsOn') : t('admin.settings.tlsOff')}
            </Fact>
            <Fact label={t('admin.settings.dataDir')}>{info.dataDir}</Fact>
            <Fact label={t('admin.settings.trustedProxies')}>
              {info.trustedProxies === 0
                ? t('admin.settings.noProxies')
                : t('admin.settings.proxies', { count: info.trustedProxies })}
            </Fact>
            <Fact label={t('admin.updates.checks')}>
              {t(`admin.updates.mode.${info.updateCheck}`, { product: brand.productName })}
            </Fact>
          </Facts>
          <Facts title={t('admin.settings.limits')}>
            <Fact label={t('admin.settings.maxUpload')}>
              {t('admin.settings.megabytes', { count: info.maxUploadMb })}
            </Fact>
            <Fact label={t('admin.settings.maxMapUpload')}>
              {t('admin.settings.megabytes', { count: info.maxMapUploadMb })}
            </Fact>
            <Fact label={t('admin.settings.sessionTtl')}>
              {t('admin.settings.days', { count: info.sessionTtlDays })}
            </Fact>
          </Facts>
          <Facts title={t('admin.settings.storage')}>
            <Fact label={t('admin.settings.database')}>{bytes(storage.databaseBytes)}</Fact>
            <Fact label={t('admin.settings.images')}>{bytes(storage.assetsBytes)}</Fact>
            <Fact label={t('admin.settings.maps')}>{bytes(storage.mapsBytes)}</Fact>
            <Fact label={t('admin.settings.total')}>
              {bytes(storage.databaseBytes + storage.assetsBytes + storage.mapsBytes)}
            </Fact>
          </Facts>
          <Facts title={t('admin.settings.contents')}>
            <Fact label={t('admin.settings.dms')}>{info.counts.dms}</Fact>
            <Fact label={t('admin.settings.players')}>{info.counts.players}</Fact>
            <Fact label={t('admin.settings.deactivated')}>{info.counts.deactivated}</Fact>
            <Fact label={t('admin.settings.universes')}>{info.counts.universes}</Fact>
            <Fact label={t('admin.settings.pages')}>{info.counts.pages}</Fact>
            <Fact label={t('admin.settings.mapCount')}>{info.counts.maps}</Fact>
            <Fact label={t('admin.settings.imageCount')}>{info.counts.assets}</Fact>
          </Facts>
        </>
      ) : null}
    </div>
  )
}
