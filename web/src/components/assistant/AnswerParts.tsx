import { Fragment } from 'react'

import type { ChatMessage } from '@/api/assistant'

import { TargetLink } from './TargetLink'

export type AnswerPart = NonNullable<ChatMessage['parts']>[number]

/**
 * Words the model wrote, in the parts the server sends: a page or map is a link only while the
 * viewer can open it (ADR-160); everything else is plain text.
 */
export function AnswerParts({ parts }: { parts: AnswerPart[] }) {
  return parts.map((part, index) =>
    part.type === 'link' ? (
      <TargetLink key={index} link={part.link}>
        {part.text}
      </TargetLink>
    ) : (
      <Fragment key={index}>{part.text}</Fragment>
    ),
  )
}
