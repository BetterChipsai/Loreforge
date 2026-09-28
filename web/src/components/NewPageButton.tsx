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
import { ALL_KINDS, kindMeta, type PageKind } from '@/kinds/meta'
import { useKindText } from '@/kinds/text'
import { useErrorMessage } from '@/lib/errors'
import { useFocusOnError } from '@/lib/useFocusOnError'

/**
 * Creates a page. New pages are DM-only until published (INV-6), so the button never asks for an
 * audience; the editor opens right after. The kind is chosen here and never changes (ADR-083):
 * under a parent, only the kinds allowed there are offered.
 */
export function NewPageButton({
  universeId,
  parent,
  kinds,
  compact,
  label,
}: {
  universeId: string
  parent?: { id: string; kind: PageKind }
  /** Offer only these kinds (e.g. just characters in the sidebar); one kind is created without asking. */
  kinds?: readonly PageKind[]
  compact?: boolean
  /** The button's label (and its accessible name when compact). */
  label?: string
}) {
  const { t } = useTranslation()
  const text = useKindText()
  const router = useRouter()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const offered: readonly PageKind[] = kinds ?? (parent ? kindMeta(parent.kind).allowedChildren : ALL_KINDS)
  const [open, setOpen] = useState(false)
  const [title, setTitle] = useState('')
  const [kind, setKind] = useState<PageKind>(offered[0] ?? 'generic')
  const opener = useRef<HTMLButtonElement>(null)

  const create = useMutation({
    mutationFn: () =>
      unwrap(
        fetchClient.POST('/api/v1/pages', {
          body: { universeId, title, kind, ...(parent ? { parentId: parent.id } : {}) },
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
  const buttonLabel = label ?? t(parent ? 'page.newChild' : 'page.new')

  const submit = (event: FormEvent) => {
    event.preventDefault()
    create.mutate()
  }

  if (offered.length === 0) return null
  return (
    <>
      <Button
        ref={opener}
        variant={compact ? 'ghost' : 'secondary'}
        size={compact ? 'icon' : 'sm'}
        className={compact ? 'size-7' : undefined}
        aria-label={compact ? buttonLabel : undefined}
        title={compact ? buttonLabel : undefined}
        onClick={() => {
          create.reset()
          setKind(offered[0] ?? 'generic')
          setOpen(true)
        }}
      >
        <Plus aria-hidden />
        {compact ? null : buttonLabel}
      </Button>
      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent title={t('page.newTitle')} description={t('page.newIntro')} returnFocusTo={opener}>
          <form ref={formRef} onSubmit={submit} className="flex flex-col gap-4" noValidate>
            {error && !error.field ? <Alert tone="error">{error.message}</Alert> : null}
            {offered.length > 1 ? (
              <fieldset className="flex flex-col gap-2">
                <legend className="mb-1 text-sm font-medium">{t('page.kind')}</legend>
                <div className="flex flex-wrap gap-x-4 gap-y-2">
                  {offered.map((option) => (
                    <label key={option} className="inline-flex items-center gap-2 text-sm">
                      <input
                        type="radio"
                        name="new-page-kind"
                        className="size-4 accent-[var(--verdigris)]"
                        checked={kind === option}
                        onChange={() => setKind(option)}
                      />
                      {text.kindName(option)}
                    </label>
                  ))}
                </div>
              </fieldset>
            ) : null}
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
