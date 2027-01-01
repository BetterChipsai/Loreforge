import i18n from 'i18next'
import LanguageDetector from 'i18next-browser-languagedetector'
import { initReactI18next } from 'react-i18next'

import deAssets from './locales/de/assets.json'
import deAssistant from './locales/de/assistant.json'
import deCommon from './locales/de/common.json'
import deHome from './locales/de/home.json'
import deCharacter from './locales/de/kinds/character.json'
import deGeneric from './locales/de/kinds/generic.json'
import deRegion from './locales/de/kinds/region.json'
import deSessionLog from './locales/de/kinds/sessionLog.json'
import deSite from './locales/de/kinds/site.json'
import deMapEditor from './locales/de/mapEditor.json'
import deMapSettings from './locales/de/mapSettings.json'
import deMaps from './locales/de/maps.json'
import deMapViewer from './locales/de/mapViewer.json'
import deRecorder from './locales/de/recorder.json'
import deRelations from './locales/de/relations.json'
import deSearch from './locales/de/search.json'
import deSuggestions from './locales/de/suggestions.json'
import deTranscripts from './locales/de/transcripts.json'
import enAssets from './locales/en/assets.json'
import enAssistant from './locales/en/assistant.json'
import enCommon from './locales/en/common.json'
import enHome from './locales/en/home.json'
import enCharacter from './locales/en/kinds/character.json'
import enGeneric from './locales/en/kinds/generic.json'
import enRegion from './locales/en/kinds/region.json'
import enSessionLog from './locales/en/kinds/sessionLog.json'
import enSite from './locales/en/kinds/site.json'
import enMapEditor from './locales/en/mapEditor.json'
import enMapSettings from './locales/en/mapSettings.json'
import enMaps from './locales/en/maps.json'
import enMapViewer from './locales/en/mapViewer.json'
import enRecorder from './locales/en/recorder.json'
import enRelations from './locales/en/relations.json'
import enSearch from './locales/en/search.json'
import enSuggestions from './locales/en/suggestions.json'
import enTranscripts from './locales/en/transcripts.json'

export const defaultNS = 'common'
export const supportedLanguages = ['en', 'de'] as const
export type Language = (typeof supportedLanguages)[number]
export const LANGUAGE_STORAGE_KEY = 'lf-lang'

/**
 * UI copy (`common`), plus one file per page kind (`kinds`, ADR-082), the relation catalogue
 * (`relations`), the page image with the image library (`assets`), the built-in assistant chat (`assistant`), and maps: what the viewer and
 * the editor share (`maps`), the viewer (`mapViewer`), the DM's editor (`mapEditor`) and its panels
 * (`mapSettings`), the search palette (`search`), the home screen (`home`), DM suggestions
 * (`suggestions`), the Discord recorder (`recorder`) and transcripts of sessions (`transcripts`).
 * Kind files are owned by their kind's module.
 */
export const resources = {
  en: {
    common: enCommon,
    kinds: {
      generic: enGeneric,
      character: enCharacter,
      region: enRegion,
      site: enSite,
      sessionLog: enSessionLog,
    },
    relations: enRelations,
    assets: enAssets,
    assistant: enAssistant,
    maps: enMaps,
    mapViewer: enMapViewer,
    mapEditor: enMapEditor,
    mapSettings: enMapSettings,
    search: enSearch,
    home: enHome,
    suggestions: enSuggestions,
    recorder: enRecorder,
    transcripts: enTranscripts,
  },
  de: {
    common: deCommon,
    kinds: {
      generic: deGeneric,
      character: deCharacter,
      region: deRegion,
      site: deSite,
      sessionLog: deSessionLog,
    },
    relations: deRelations,
    assets: deAssets,
    assistant: deAssistant,
    maps: deMaps,
    mapViewer: deMapViewer,
    mapEditor: deMapEditor,
    mapSettings: deMapSettings,
    search: deSearch,
    home: deHome,
    suggestions: deSuggestions,
    recorder: deRecorder,
    transcripts: deTranscripts,
  },
} as const

void i18n
  .use(LanguageDetector)
  .use(initReactI18next)
  .init({
    resources,
    defaultNS,
    ns: [
      defaultNS,
      'kinds',
      'relations',
      'assets',
      'assistant',
      'maps',
      'mapViewer',
      'mapEditor',
      'mapSettings',
      'search',
      'home',
      'suggestions',
      'recorder',
      'transcripts',
    ],
    fallbackLng: 'en',
    supportedLngs: supportedLanguages,
    nonExplicitSupportedLngs: true,
    load: 'languageOnly',
    initAsync: false,
    // React already escapes interpolated values.
    interpolation: { escapeValue: false },
    detection: {
      order: ['localStorage', 'navigator'],
      lookupLocalStorage: LANGUAGE_STORAGE_KEY,
      caches: ['localStorage'],
    },
  })

function syncDocumentLanguage(language: string | undefined) {
  if (typeof document !== 'undefined' && language) {
    document.documentElement.lang = language.split('-')[0] ?? 'en'
  }
}

syncDocumentLanguage(i18n.resolvedLanguage)
i18n.on('languageChanged', syncDocumentLanguage)

export function currentLanguage(): Language {
  const resolved = i18n.resolvedLanguage
  return supportedLanguages.find((language) => language === resolved) ?? 'en'
}

export default i18n
