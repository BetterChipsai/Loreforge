import { queryOptions } from '@tanstack/react-query'

import { fetchClient, unwrap } from './client'
import type { components } from './schema.gen'

export type Skill = components['schemas']['Skill']
export type CheckSuggestions = components['schemas']['CheckSuggestionsView']
export type CheckSuggestion = components['schemas']['CheckView']
export type KnowledgeSuggestion = components['schemas']['KnowledgeSuggestionView']
export type SuggestionLanguage = components['schemas']['SuggestionLanguage']
export type SuggestChecksRequest = components['schemas']['SuggestChecksRequest']
export type SuggestKnowledgeRequest = components['schemas']['SuggestKnowledgeRequest']
export type RevealKnowledgeRequest = components['schemas']['RevealKnowledgeRequest']

/** The 5e skills, then the six abilities, in the order the picker lists them. */
export const SKILLS: readonly Skill[] = [
  'acrobatics',
  'animalHandling',
  'arcana',
  'athletics',
  'deception',
  'history',
  'insight',
  'intimidation',
  'investigation',
  'medicine',
  'nature',
  'perception',
  'performance',
  'persuasion',
  'religion',
  'sleightOfHand',
  'stealth',
  'survival',
  'strength',
  'dexterity',
  'constitution',
  'intelligence',
  'wisdom',
  'charisma',
]

/** The module switch and whether a model is set up (DM only, ADR-156). Not content: no viewer scope. */
export const suggestionsModuleQuery = queryOptions({
  queryKey: ['admin', 'dm-suggestions'],
  queryFn: () => unwrap(fetchClient.GET('/api/v1/admin/modules/dm-suggestions')),
})

export const setSuggestionsModule = (enabled: boolean) =>
  unwrap(fetchClient.PUT('/api/v1/admin/modules/dm-suggestions', { body: { enabled } }))

/** The checks that fit; closing the dialog aborts the request, which frees the model. */
export const suggestChecks = (body: SuggestChecksRequest, signal?: AbortSignal) =>
  unwrap(fetchClient.POST('/api/v1/suggestions/checks', { body, ...(signal ? { signal } : {}) }))

export const suggestKnowledge = (body: SuggestKnowledgeRequest, signal?: AbortSignal) =>
  unwrap(fetchClient.POST('/api/v1/suggestions/knowledge', { body, ...(signal ? { signal } : {}) }))

/** Reveals the text to one player; the reply is the page as the DM sees it. */
export const revealKnowledge = (body: RevealKnowledgeRequest) =>
  unwrap(fetchClient.POST('/api/v1/suggestions/reveal', { body }))
