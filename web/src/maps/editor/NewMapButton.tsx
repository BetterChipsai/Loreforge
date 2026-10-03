import { useMutation, useQueryClient } from '@tanstack/react-query'
import { useRouter } from '@tanstack/react-router'
import { Plus } from 'lucide-react'
import { type FormEvent, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { createMap, mapChanged } from '@/api/maps'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { PagePicker, type PickedPage } from '@/kinds/relations/PagePicker'
import { useErrorMessage } from '@/lib/errors'
import { useFocusOnError } from '@/lib/useFocusOnError'

/** What a map can show (SPEC §8): a region or a site, which then lists the map. */
const DEPICTABLE = ['region', 'site'] as const

/**
 * "New map" for DMs, on the maps list. New maps are DM-only until published (INV-6), so the
 * dialog asks only for a title and, optionally, the region or site the map shows; the editor
 * opens right after, where the image is uploaded.
 */
export function NewMapButton({ universeId }: { universeId: string }) {
  const { t } = useTranslation('mapSettings')
  const router = useRouter()
  const queryClient = useQueryClient()
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const opener = useRef<HTMLButtonElement>(null)
  const [open, setOpen] = useState(false)
  const [title, setTitle] = useState('')
  const [depicts, setDepicts] = useState<PickedPage | undefined>(undefined)
  // A new object per blank attempt, so focus moves to the title each time.
  const [blank, setBlank] = useState<object | null>(null)

  const create = useMutation({
    mutationFn: () => createMap({ universeId, title, ...(depicts ? { depictsPageId: depicts.id } : {}) }),
    // The reply is the map as the DM sees it: it goes under the key of the viewer the request was
    // sent as, never under a player's the DM switched to meanwhile.
    onMutate: () => ({ sentAs: scope }),
    onSuccess: (map, _variables, { sentAs }) => {
      mapChanged(queryClient, sentAs, map)
      setOpen(false)
      void router.navigate({ to: '/maps/$mapId/edit', params: { mapId: map.id } })
    },
  })
  const error = create.error ? toMessage(create.error) : undefined
  const formRef = useFocusOnError(blank ?? create.error)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    if (!title.trim()) {
      setBlank({})
      return
    }
    setBlank(null)
    create.mutate()
  }

  const titleError = blank ? t('newMap.titleRequired') : error?.field === 'title' ? error.message : undefined
  const depictsError = error?.field === 'depictsPageId' ? error.message : undefined
  const otherError =
    error && error.field !== 'title' && error.field !== 'depictsPageId' ? error.message : undefined

  return (
    <>
      <Button
        ref={opener}
        variant="secondary"
        size="sm"
        onClick={() => {
          create.reset()
          setBlank(null)
          setTitle('')
          setDepicts(undefined)
          setOpen(true)
        }}
      >
        <Plus aria-hidden />
        {t('newMap.button')}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent title={t('newMap.title')} description={t('newMap.intro')} returnFocusTo={opener}>
          <form ref={formRef} onSubmit={submit} className="flex flex-col gap-4" noValidate>
            {otherError ? <Alert tone="error">{otherError}</Alert> : null}
            <Field label={t('newMap.mapTitle')} error={titleError}>
              <Input value={title} maxLength={200} onChange={(event) => setTitle(event.target.value)} />
            </Field>
            <div className="flex flex-col gap-1.5">
              <PagePicker
                label={t('newMap.depicts')}
                kinds={DEPICTABLE}
                exclude=""
                value={depicts}
                onChange={setDepicts}
              />
              {depictsError ? (
                <p role="alert" className="text-sm text-wax">
                  {depictsError}
                </p>
              ) : null}
            </div>
            <div className="flex justify-end">
              <Button type="submit" variant="primary" disabled={create.isPending}>
                {t('newMap.create')}
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </>
  )
}
