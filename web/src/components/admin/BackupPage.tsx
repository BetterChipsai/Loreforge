import { Download } from 'lucide-react'
import type { ReactNode } from 'react'
import { useTranslation } from 'react-i18next'

import { BACKUP_URL, EXPORT_URL } from '@/api/admin'
import { Button } from '@/components/ui/button'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

/**
 * Admin → Backup & export (SPEC §10, ADR-128/129). Both are plain downloads, so the browser saves
 * even a large backup without holding it in memory. Restoring replaces a whole instance, so it runs
 * on the server (`loreforge restore`), as the README describes.
 */
export function BackupPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('admin.backup.title'))

  return (
    <div className="flex max-w-3xl flex-col gap-6">
      <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('admin.backup.title')}</h1>
      <p className="max-w-[68ch] text-muted">{t('admin.backup.intro')}</p>
      <Part title={t('admin.backup.backupTitle')} body={t('admin.backup.backupBody')}>
        <Button asChild variant="primary">
          <a href={BACKUP_URL} download>
            <Download aria-hidden />
            {t('admin.backup.backupAction')}
          </a>
        </Button>
        <p className="text-sm text-muted">{t('admin.backup.backupWait')}</p>
      </Part>
      <Part title={t('admin.backup.exportTitle')} body={t('admin.backup.exportBody')}>
        <Button asChild>
          <a href={EXPORT_URL} download>
            <Download aria-hidden />
            {t('admin.backup.exportAction')}
          </a>
        </Button>
      </Part>
      <Part title={t('admin.backup.restoreTitle')} body={t('admin.backup.restoreBody')}>
        <pre className="overflow-x-auto rounded-sm border border-line bg-surface p-3 text-sm">
          <code>{t('admin.backup.restoreCommand')}</code>
        </pre>
      </Part>
    </div>
  )
}

function Part({ title, body, children }: { title: string; body: string; children: ReactNode }) {
  return (
    <section className="flex flex-col items-start gap-3 border-t border-line pt-4">
      <h2 className="font-serif text-xl font-semibold">{title}</h2>
      <p className="max-w-[68ch]">{body}</p>
      {children}
    </section>
  )
}
