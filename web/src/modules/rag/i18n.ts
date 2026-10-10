import i18n from '@/i18n'

import de from './locales/de.json'
import en from './locales/en.json'

/** The module's namespace: its copy lives with the module, not in the base locale files. */
export const RAG_NS = 'rag'

export const ragResources = { en, de } as const

/** Adds the module's copy to the app's i18n instance. Safe to call more than once. */
export function registerRagLocales(): void {
  for (const [language, bundle] of Object.entries(ragResources)) {
    if (!i18n.hasResourceBundle(language, RAG_NS)) i18n.addResourceBundle(language, RAG_NS, bundle)
  }
}

registerRagLocales()
