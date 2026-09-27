import { createContext, useContext } from 'react'

import type { Audience } from '@/api/content'
import type { components } from '@/api/schema.gen'
import type { User } from '@/api/users'

type MentionStatus = components['schemas']['MentionStatus']

/**
 * What the editor's node views need from the page around them. Node views render inside
 * `EditorContent`, so they read this context like any other component.
 */
export interface EditorEnvironment {
  players: User[]
  names: Map<string, string>
  /** Effective audiences of saved secret blocks (the server computes them, INV-3). */
  secretEffective: Map<string, Audience>
  /** The audience every block is narrowed by: the page's effective audience. */
  pageEffective: Audience | undefined
  mentionStatus: Map<string, MentionStatus>
}

export const EditorEnvironmentContext = createContext<EditorEnvironment>({
  players: [],
  names: new Map(),
  secretEffective: new Map(),
  pageEffective: undefined,
  mentionStatus: new Map(),
})

export function useEditorEnvironment(): EditorEnvironment {
  return useContext(EditorEnvironmentContext)
}
