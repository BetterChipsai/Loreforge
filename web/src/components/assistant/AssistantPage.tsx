import { useQuery } from '@tanstack/react-query'
import { Link } from '@tanstack/react-router'
import { ArrowLeft } from 'lucide-react'
import { useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import {
  chatStatusQuery,
  conversationQuery,
  conversationsQuery,
  type Conversation,
  useCreateConversation,
  useDeleteConversation,
} from '@/api/assistant'
import { ApiRequestError } from '@/api/client'
import { useViewerScope } from '@/api/viewer'
import { Alert } from '@/components/ui/alert'
import { Button } from '@/components/ui/button'
import { ConfirmDialog } from '@/components/ui/dialog'
import { cn } from '@/lib/cn'
import { useErrorMessage } from '@/lib/errors'

import { Composer } from './Composer'
import { ConversationList } from './ConversationList'
import { PlotHolePanel } from './PlotHolePanel'
import { Thread } from './Thread'
import { useTurn } from './useTurn'

/**
 * Where the page is: a chat (`c`), a new one (`composing`), the Plothole finder (`holes`, with the
 * check it shows in `check`), or on phones the list.
 */
export interface AssistantLocation {
  c?: string | undefined
  composing?: boolean | undefined
  holes?: boolean | undefined
  check?: string | undefined
}

/**
 * The assistant: the owner's chats on the left, the open one on the right (one column on phones).
 * The server runs the model with the tools this view may use; this page only shows the stored
 * transcript and streams the answer being written. Everything the model says is plain text.
 */
export function AssistantPage({
  conversationId,
  composing,
  holes,
  check,
  onNavigate,
}: AssistantLocation & { conversationId?: string | undefined; onNavigate: (to: AssistantLocation) => void }) {
  const { t } = useTranslation('assistant')
  const scope = useViewerScope()
  const toMessage = useErrorMessage()
  const status = useQuery(chatStatusQuery(scope))
  const list = useQuery({ ...conversationsQuery(scope), enabled: status.data?.available === true })
  const turn = useTurn()
  const create = useCreateConversation()
  const remove = useDeleteConversation()
  const [draft, setDraft] = useState('')
  const composer = useRef<HTMLTextAreaElement>(null)
  const [deleting, setDeleting] = useState<Conversation | null>(null)
  // An error belongs to the chat and the view it happened in.
  const place = `${scope.key}|${conversationId ?? (composing ? 'new' : '')}`
  const [errorPlace, setErrorPlace] = useState(place)
  if (errorPlace !== place) {
    setErrorPlace(place)
    turn.clearError()
  }

  const liveHere = Boolean(turn.live && turn.live.conversationId === conversationId)
  const detail = useQuery({
    ...conversationQuery(scope, conversationId ?? '', liveHere),
    enabled: status.data?.available === true && Boolean(conversationId),
    refetchOnWindowFocus: !liveHere,
  })

  if (status.isPending) return null
  if (!status.data?.available) {
    return (
      <div className="flex max-w-3xl flex-col gap-4">
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('title')}</h1>
        <p className="text-muted">{t('unavailable')}</p>
        {scope.isDm ? (
          <p className="text-sm text-muted">
            {t('unavailableDm')}{' '}
            <Link to="/admin/modules" className="underline underline-offset-2">
              {t('unavailableDmLink')}
            </Link>
          </p>
        ) : null}
      </div>
    )
  }

  const maxChars = status.data.maxMessageChars
  const items = list.data?.items ?? []
  // The Plothole finder is a DM's, in their own view (ADR-162).
  const finder = scope.isDm && holes === true
  const open = Boolean(conversationId) || composing === true || finder
  const missing =
    !liveHere &&
    detail.error instanceof ApiRequestError &&
    (detail.error.status === 404 || detail.error.code === 'not_found')
  // One answer at a time per person: while one streams here, no other chat can send either.
  const answering = Boolean(turn.live) || detail.data?.answering === true
  const stillAnswering = !liveHere && detail.data?.answering === true

  // `said` is a command from a Sourcebooks card (roll again); the composer's own text stays as typed.
  const submit = async (said?: string) => {
    const message = (said ?? draft).trim()
    if (!message || answering) return
    if (said === undefined) setDraft('')
    let id = conversationId
    if (!id || missing) {
      try {
        id = (await create.mutateAsync()).id
      } catch (error) {
        turn.fail(error)
        if (said === undefined) setDraft(message)
        return
      }
      onNavigate({ c: id })
    }
    const stored = id === conversationId ? detail.data?.messages : undefined
    const accepted = await turn.send(id, message, stored?.[stored.length - 1]?.id ?? null)
    if (!accepted && said === undefined) setDraft((current) => current || message)
  }

  const confirmDelete = () => {
    if (!deleting) return
    const id = deleting.id
    remove.mutate(id, {
      onSuccess: () => {
        turn.drop(id)
        setDeleting(null)
        if (id === conversationId) onNavigate({})
      },
    })
  }

  const errorMessage = turn.error ? toMessage(turn.error).message : null

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-col gap-1">
        <h1 className="font-serif text-2xl font-semibold md:text-3xl">{t('title')}</h1>
        <p className="max-w-[68ch] text-muted">{t('intro')}</p>
        <p className="max-w-[68ch] text-sm text-muted">
          {t('privacy')}
          {scope.viewingAs ? ` ${t('privacyViewAs')}` : ''}
          {scope.isDm ? ` ${t('privacyDm')}` : ''}
        </p>
        {status.data.cloud ? <p className="max-w-[68ch] text-sm font-medium">{t('privacyCloud')}</p> : null}
      </div>

      <div className="grid gap-6 md:grid-cols-[16rem_minmax(0,1fr)]">
        <div className={cn(open && 'hidden md:block')}>
          <ConversationList
            items={items}
            currentId={finder ? undefined : conversationId}
            onOpen={(id) => onNavigate({ c: id })}
            onNew={() => onNavigate({ composing: true })}
            onDelete={setDeleting}
            onPlotHoles={scope.isDm ? () => onNavigate({ holes: true }) : undefined}
            plotHolesOpen={finder}
          />
        </div>

        <section
          aria-label={finder ? t('plotHoles.title') : t('thread')}
          className={cn('flex min-w-0 flex-col gap-4', !open && 'hidden md:flex')}
        >
          <Button size="sm" variant="ghost" className="self-start md:hidden" onClick={() => onNavigate({})}>
            <ArrowLeft aria-hidden />
            {t('back')}
          </Button>

          {finder ? (
            <PlotHolePanel checkId={check} onOpenCheck={(id) => onNavigate({ holes: true, check: id })} />
          ) : missing ? (
            <div className="flex flex-col items-start gap-3">
              <Alert tone="error">{t('notFound')}</Alert>
              <Button size="sm" onClick={() => onNavigate({ composing: true })}>
                {t('newChat')}
              </Button>
            </div>
          ) : (
            <>
              {detail.isError ? <Alert tone="error">{t('loadFailed')}</Alert> : null}
              <Thread
                messages={detail.data?.messages ?? []}
                live={liveHere ? turn.live : null}
                stillAnswering={stillAnswering}
                conversationId={conversationId ?? ''}
                onAnswered={() => composer.current?.focus()}
                onSay={(message) => {
                  // The card's button is disabled once the turn starts: focus moves first.
                  composer.current?.focus()
                  void submit(message)
                }}
                busy={answering}
              />
              {errorMessage ? <Alert tone="error">{errorMessage}</Alert> : null}
              <div className="sticky bottom-0 -mx-4 bg-bg px-4 pt-2 pb-[max(1rem,env(safe-area-inset-bottom))] md:static md:mx-0 md:px-0">
                <Composer
                  value={draft}
                  onChange={setDraft}
                  onSend={() => void submit()}
                  onStop={() => {
                    const running = turn.live?.conversationId ?? conversationId
                    if (running) void turn.stop(running)
                  }}
                  answering={answering}
                  maxChars={maxChars}
                  inputRef={composer}
                />
              </div>
            </>
          )}
        </section>
      </div>

      <ConfirmDialog
        open={deleting !== null}
        onOpenChange={(next) => {
          if (!next) {
            setDeleting(null)
            remove.reset()
          }
        }}
        title={t('deleteTitle')}
        description={t('deleteBody')}
        confirmLabel={t('deleteConfirm')}
        onConfirm={confirmDelete}
        pending={remove.isPending}
        error={remove.error ? toMessage(remove.error).message : undefined}
      />
    </div>
  )
}
