import { useTranslation } from 'react-i18next'

import { setViewAs } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'

/** Shown instead of DM tools while viewing as a player: that view is read-only. */
export function ViewingAsNotice() {
  const { t } = useTranslation()
  return (
    <div className="flex max-w-xl flex-col gap-4">
      <Alert>{t('editor.viewingAs')}</Alert>
      <div>
        <Button variant="secondary" onClick={() => setViewAs(null)}>
          {t('viewAs.stop')}
        </Button>
      </div>
    </div>
  )
}
