import { useMutation, useQueryClient } from '@tanstack/react-query'
import { useRouter } from '@tanstack/react-router'
import { Plus } from 'lucide-react'
import { type FormEvent, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { contentChanged } from '@/api/content'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { useErrorMessage } from '@/lib/errors'
import { useFocusOnError } from '@/lib/useFocusOnError'

/**
 * Creates a page. New pages are DM-only until published (INV-6), so the button never asks for an
 * audience; the editor opens right after.
 */
export function NewPageButton({
  universeId,
  parentId,
  compact,
}: {
  universeId: string
  parentId?: string
  compact?: boolean
}) {
  const { t } = useTranslation()
  const router = useRouter()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const [open, setOpen] = useState(false)
  const [title, setTitle] = useState('')
  const opener = useRef<HTMLButtonElement>(null)

  const create = useMutation({
    mutationFn: () =>
      unwrap(
        fetchClient.POST('/api/v1/pages', {
          body: { universeId, title, ...(parentId ? { parentId } : {}) },
        }),
      ),
    onSuccess: (page) => {
      contentChanged(queryClient)
      setOpen(false)
      setTitle('')
      void router.navigate({ to: '/edit/$pageId', params: { pageId: page.id } })
    },
  })
  const error = create.error ? toMessage(create.error) : undefined
  const formRef = useFocusOnError(create.error)

  const submit = (event: FormEvent) => {
    event.preventDefault()
    create.mutate()
  }

  return (
    <>
      <Button
        ref={opener}
        variant={compact ? 'ghost' : 'secondary'}
        size={compact ? 'icon' : 'sm'}
        className={compact ? 'size-7' : undefined}
        aria-label={compact ? t('page.new') : undefined}
        title={compact ? t('page.new') : undefined}
        onClick={() => {
          create.reset()
          setOpen(true)
        }}
      >
        <Plus aria-hidden />
        {compact ? null : t(parentId ? 'page.newChild' : 'page.new')}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent title={t('page.newTitle')} description={t('page.newIntro')} returnFocusTo={opener}>
          <form ref={formRef} onSubmit={submit} className="flex flex-col gap-4" noValidate>
            {error && !error.field ? <Alert tone="error">{error.message}</Alert> : null}
            <Field label={t('page.title')} error={error?.field === 'title' ? error.message : undefined}>
              <Input value={title} onChange={(event) => setTitle(event.target.value)} maxLength={200} />
            </Field>
            <div className="flex justify-end">
              <Button type="submit" variant="primary" disabled={create.isPending}>
                {t('page.create')}
              </Button>
            </div>
          </form>
        </DialogContent>
      </Dialog>
    </>
  )
}
