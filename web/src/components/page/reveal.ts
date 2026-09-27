import type { JSONContent } from '@tiptap/core'

import type { Audience } from '@/api/content'

/** The document with one secret block's audience changed (a reveal is an ordinary save). */
export function withSecretAudience(doc: JSONContent, blockId: string, audience: Audience): JSONContent {
  return {
    ...doc,
    content: (doc.content ?? []).map((node) =>
      node.type === 'secretBlock' && node.attrs?.id === blockId
        ? { ...node, attrs: { ...node.attrs, audience } }
        : node,
    ),
  }
}
