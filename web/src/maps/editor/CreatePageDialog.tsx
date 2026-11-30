import { useQueryClient } from '@tanstack/react-query'
import { type FormEvent, type RefObject, useId, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { contentChanged } from '@/api/content'
import type { MapView } from '@/api/maps'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { ALL_KINDS, type PageKind } from '@/kinds/meta'
import { useKindText } from '@/kinds/text'
import { type FormError, useErrorMessage } from '@/lib/errors'

import { createPage } from './createPage'
import { partPageParent } from './editorModel'
import type { WriteResult } from './writes'

export interface CreatePageDialogProps {
  map: MapView
  /** The part's label as the DM last set it, which its save may not have reached the cache with. */
  title: string
  /** The kind the page starts as: a site for a pin, a region for an area. */
  defaultKind: PageKind
  /**
   * Whose copy the dialog's title, intro, retry and failure use: `createPage` names a pin,
   * `createAreaPage` an area. The fields' copy is the same for both.
   */
  copy: 'createPage' | 'createAreaPage'
  /** Links the part to the new page; `done` is what the status line then says. */
  link: (pageId: string, done: string) => Promise<WriteResult<unknown>>
  /** The status line once the part is linked, given the page's title. */
  doneMessage: (title: string) => string
  onClose: () => void
  onLinked: () => void
  returnFocusTo?: RefObject<HTMLElement | null>
}

/**
 * "Create page from pin" (SPEC §8) or "from area": a page titled like the part, of `defaultKind`
 * unless the DM picks another, under the page the map depicts where that kind may sit. Like every
 * new page it is DM-only (INV-6). Once it exists, the part links to it.
 */
export function CreatePageDialog({
  map,
  title: initialTitle,
  defaultKind,
  copy,
  link: linkPart,
  doneMessage,
  onClose,
  onLinked,
  returnFocusTo,
}: CreatePageDialogProps) {
  const { t } = useTranslation('mapEditor')
  const text = useKindText()
  const toMessage = useErrorMessage()
  const queryClient = useQueryClient()
  const kindName = useId()
  const [title, setTitle] = useState(initialTitle)
  const [kind, setKind] = useState<PageKind>(defaultKind)
  const [pending, setPending] = useState(false)
  const [error, setError] = useState<FormError>()
  // A page made on an earlier try whose link failed: trying again only links it.
  const [created, setCreated] = useState<{ id: string; title: string }>()
  const parent = partPageParent(map, kind)

  const link = async (page: { id: string; title: string }) => {
    const linked = await linkPart(page.id, doneMessage(page.title))
    if (linked.ok) {
      onLinked()
      onClose()
      return
    }
    setError({
      message: t(`${copy}.linkFailed`, { title: page.title, reason: linked.error.message }),
      field: undefined,
    })
  }

  const submit = async (event: FormEvent) => {
    event.preventDefault()
    if (pending) return
    setPending(true)
    setError(undefined)
    try {
      let page = created
      if (!page) {
        const view = await createPage({
          universeId: map.universe.id,
          title: title.trim(),
          kind,
          ...(parent ? { parentId: parent.id } : {}),
        })
        page = { id: view.id, title: view.title }
        setCreated(page)
        contentChanged(queryClient)
      }
      await link(page)
    } catch (failure) {
      setError(toMessage(failure))
    } finally {
      setPending(false)
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent
        title={t(`${copy}.title`)}
        description={t(`${copy}.intro`)}
        {...(returnFocusTo ? { returnFocusTo } : {})}
      >
        <form onSubmit={(event) => void submit(event)} className="flex flex-col gap-4" noValidate>
          {error && error.field !== 'title' ? <Alert tone="error">{error.message}</Alert> : null}
          <Field
            label={t('createPage.pageTitle')}
            error={error?.field === 'title' ? error.message : undefined}
          >
            <Input
              value={title}
              maxLength={200}
              disabled={created !== undefined}
              onChange={(event) => setTitle(event.target.value)}
            />
          </Field>
          <fieldset className="flex flex-col gap-2" disabled={created !== undefined}>
            <legend className="mb-1 text-sm font-medium">{t('createPage.kind')}</legend>
            <div className="flex flex-wrap gap-x-4 gap-y-2">
              {ALL_KINDS.map((option) => (
                <label key={option} className="inline-flex min-h-6 items-center gap-2 text-sm">
                  <input
                    type="radio"
                    name={kindName}
                    className="size-4 accent-[var(--verdigris)]"
                    checked={kind === option}
                    onChange={() => setKind(option)}
                  />
                  {text.kindName(option)}
                </label>
              ))}
            </div>
          </fieldset>
          <p className="text-sm text-muted">
            {parent ? t('createPage.under', { title: parent.title }) : t('createPage.topLevel')}
          </p>
          <div className="flex justify-end">
            <Button type="submit" variant="primary" disabled={pending}>
              {created ? t(`${copy}.retry`) : t('createPage.submit')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  )
}
