import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'

import { type Recording, soundUrl } from '@/api/transcripts'
import { Alert } from '@/components/ui/alert'

/** What to play: a recording from a moment on. `request` tells the same moment asked for twice. */
export interface PlayRequest {
  recording: Recording
  fromMs: number
  request: number
}

/** The player at the foot of the page. It plays one player's recording at a time. */
export function Player({ transcriptId, play }: { transcriptId: string; play: PlayRequest }) {
  const { t } = useTranslation('transcripts')
  const audio = useRef<HTMLAudioElement>(null)
  const [failed, setFailed] = useState(false)
  const { recording, fromMs, request } = play
  const source = soundUrl(transcriptId, recording.id)
  const label = t('player.label', { speaker: recording.speaker })

  useEffect(() => {
    const element = audio.current
    if (!element) return
    const begin = () => {
      element.currentTime = fromMs / 1000
      // The browser may refuse to start by itself; the controls are there for that.
      void element.play()?.catch(() => undefined)
    }
    // A position can only be set once the browser knows how long the recording is.
    if (element.readyState >= HTMLMediaElement.HAVE_METADATA) {
      begin()
      return
    }
    element.addEventListener('loadedmetadata', begin, { once: true })
    element.load()
    return () => element.removeEventListener('loadedmetadata', begin)
  }, [source, fromMs, request])

  return (
    <div data-page-player className="sticky bottom-0 flex flex-col gap-2 border-t border-line bg-bg py-3">
      <p className="text-sm font-medium">{label}</p>
      {/* Its captions are the transcript itself, on the same page. */}
      {/* eslint-disable-next-line jsx-a11y/media-has-caption */}
      <audio
        key={source}
        ref={audio}
        src={source}
        controls
        preload="metadata"
        aria-label={label}
        className="w-full max-w-2xl"
        onError={() => setFailed(true)}
        onLoadedMetadata={() => setFailed(false)}
      />
      {failed ? <Alert tone="error">{t('player.failed')}</Alert> : null}
    </div>
  )
}
