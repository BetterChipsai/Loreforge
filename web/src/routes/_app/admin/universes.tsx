import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { createFileRoute, redirect } from '@tanstack/react-router'
import { type FormEvent, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { fetchClient, unwrap } from '@/api/client'
import { type Audience, contentChanged, treeQuery, type UniverseView, universesQuery } from '@/api/content'
import { usePlayers } from '@/api/users'
import { useViewerScope } from '@/api/viewer'
import { AudienceControl, SealLabel } from '@/components/audience'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog, Dialog, DialogContent } from '@/components/ui/dialog'
import { Field } from '@/components/ui/field'
import { Input } from '@/components/ui/input'
import { DM_ONLY, sameAudience } from '@/lib/audience'
import { useErrorMessage } from '@/lib/errors'
import { useFocusOnError } from '@/lib/useFocusOnError'
import { useDocumentTitle } from '@/lib/useDocumentTitle'

export const Route = createFileRoute('/_app/admin/universes')({
  beforeLoad: ({ context }) => {
    if (context.me.role !== 'dm') throw redirect({ to: '/' })
  },
  component: UniversesPage,
})

/** Admin → universes (SPEC §3): create, rename, set the audience and home page, delete empty ones. */
function UniversesPage() {
  const { t } = useTranslation()
  useDocumentTitle(t('admin.universes.title'))
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const universes = useQuery({ ...universesQuery(scope), enabled: scope.isDm })
  const { names } = usePlayers(scope.isDm)
  const [editing, setEditing] = useState<UniverseView | 'new' | null>(null)
  const [deleting, setDeleting] = useState<UniverseView | null>(null)
  const opener = useRef<HTMLElement | null>(null)

  return (
    <div className="flex max-w-3xl flex-col gap-6">
      <header className="flex flex-wrap items-center justify-between gap-3">
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('admin.universes.title')}</h1>
        <Button
          variant="primary"
          onClick={(event) => {
            opener.current = event.currentTarget
            setEditing('new')
          }}
        >
          {t('admin.universes.create')}
        </Button>
      </header>
      <p className="max-w-[68ch] text-muted">{t('admin.universes.intro')}</p>
      {universes.isError ? <Alert tone="error">{toMessage(universes.error).message}</Alert> : null}
      {universes.data?.length === 0 ? <p className="text-muted">{t('admin.universes.empty')}</p> : null}
      <ul className="divide-y divide-line border-y border-line">
        {(universes.data ?? []).map((universe) => (
          <li key={universe.id} className="flex flex-wrap items-center justify-between gap-3 py-3">
            <div className="min-w-0">
              <p className="font-medium">{universe.name}</p>
              {universe.dm ? (
                <SealLabel audience={universe.dm.audience} names={names} className="mt-1" />
              ) : null}
            </div>
            <div className="flex gap-2">
              <Button
                variant="secondary"
                size="sm"
                onClick={(event) => {
                  opener.current = event.currentTarget
                  setEditing(universe)
                }}
              >
                {t('admin.universes.edit')}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                onClick={(event) => {
                  opener.current = event.currentTarget
                  setDeleting(universe)
                }}
              >
                {t('admin.universes.delete')}
              </Button>
            </div>
          </li>
        ))}
      </ul>
      {editing ? (
        <UniverseDialog
          universe={editing === 'new' ? null : editing}
          onDone={() => setEditing(null)}
          returnFocusTo={opener}
        />
      ) : null}
      {deleting ? (
        <DeleteUniverse universe={deleting} onDone={() => setDeleting(null)} returnFocusTo={opener} />
      ) : null}
    </div>
  )
}

function UniverseDialog({
  universe,
  onDone,
  returnFocusTo,
}: {
  universe: UniverseView | null
  onDone: () => void
  returnFocusTo: React.RefObject<HTMLElement | null>
}) {
  const { t } = useTranslation()
  const scope = useViewerScope()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const { players } = usePlayers(true)
  const [name, setName] = useState(universe?.name ?? '')
  const [summary, setSummary] = useState(universe?.summary ?? '')
  const [audience, setAudience] = useState<Audience>(universe?.dm?.audience ?? DM_ONLY)
  // The home page is sent only when the DM picks one: a stored home page in the trash (which the
  // list can't offer) then stays as it is.
  const [homePageId, setHomePageId] = useState<string | null>(null)
  const tree = useQuery({ ...treeQuery(scope, universe?.id ?? ''), enabled: Boolean(universe) })
  const stored = universe?.dm?.homePageId ?? ''
  const shownHomePage = homePageId ?? ((tree.data ?? []).some((node) => node.id === stored) ? stored : '')

  const save = useMutation({
    mutationFn: () =>
      universe
        ? unwrap(
            fetchClient.PATCH('/api/v1/universes/{id}', {
              params: { path: { id: universe.id } },
              body: {
                name,
                summary: summary.trim() ? summary : null,
                // Unchanged, the audience isn't sent: it may name someone who has since become a DM.
                ...(universe.dm && sameAudience(audience, universe.dm.audience) ? {} : { audience }),
                ...(homePageId === null ? {} : { homePageId: homePageId || null }),
              },
            }),
          )
        : unwrap(
            fetchClient.POST('/api/v1/universes', {
              body: { name, audience, ...(summary.trim() ? { summary } : {}) },
            }),
          ),
    onSuccess: () => {
      contentChanged(queryClient)
      onDone()
    },
  })
  const error = save.error ? toMessage(save.error) : undefined
  const formRef = useFocusOnError(save.error)
  const submit = (event: FormEvent) => {
    event.preventDefault()
    save.mutate()
  }

  return (
    <Dialog open onOpenChange={(open) => !open && onDone()}>
      <DialogContent
        title={
          universe
            ? t('admin.universes.editTitle', { name: universe.name })
            : t('admin.universes.createTitle')
        }
        returnFocusTo={returnFocusTo}
      >
        <form ref={formRef} onSubmit={submit} className="flex flex-col gap-4" noValidate>
          {error && !error.field ? <Alert tone="error">{error.message}</Alert> : null}
          <Field
            label={t('admin.universes.name')}
            error={error?.field === 'name' ? error.message : undefined}
          >
            <Input value={name} maxLength={100} onChange={(event) => setName(event.target.value)} />
          </Field>
          <Field
            label={t('admin.universes.summary')}
            hint={t('admin.universes.summaryHint')}
            error={error?.field === 'summary' ? error.message : undefined}
          >
            <Input value={summary} maxLength={300} onChange={(event) => setSummary(event.target.value)} />
          </Field>
          <AudienceControl
            legend={t('admin.universes.audience')}
            value={audience}
            onChange={setAudience}
            players={players}
          />
          {universe ? (
            <Field
              label={t('admin.universes.homePage')}
              error={error?.field === 'homePageId' ? error.message : undefined}
            >
              <select
                className="h-10 rounded-sm border border-control-border bg-surface px-2 text-sm"
                value={shownHomePage}
                onChange={(event) => setHomePageId(event.target.value)}
              >
                <option value="">{t('admin.universes.noHomePage')}</option>
                {(tree.data ?? []).map((node) => (
                  <option key={node.id} value={node.id}>
                    {node.title}
                  </option>
                ))}
              </select>
            </Field>
          ) : null}
          <div className="flex justify-end">
            <Button type="submit" variant="primary" disabled={save.isPending}>
              {universe ? t('common.save') : t('admin.universes.create')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  )
}

function DeleteUniverse({
  universe,
  onDone,
  returnFocusTo,
}: {
  universe: UniverseView
  onDone: () => void
  returnFocusTo: React.RefObject<HTMLElement | null>
}) {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const toMessage = useErrorMessage()
  const remove = useMutation({
    mutationFn: () =>
      unwrap(fetchClient.DELETE('/api/v1/universes/{id}', { params: { path: { id: universe.id } } })),
    onSuccess: () => {
      contentChanged(queryClient)
      onDone()
    },
  })
  return (
    <ConfirmDialog
      open
      onOpenChange={(open) => !open && onDone()}
      title={t('admin.universes.deleteTitle', { name: universe.name })}
      description={t('admin.universes.deleteBody')}
      confirmLabel={t('admin.universes.delete')}
      pending={remove.isPending}
      error={remove.error ? toMessage(remove.error).message : undefined}
      returnFocusTo={returnFocusTo}
      onConfirm={() => remove.mutate()}
    />
  )
}
