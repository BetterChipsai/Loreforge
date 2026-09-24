import i18n from 'i18next'
import LanguageDetector from 'i18next-browser-languagedetector'
import { initReactI18next } from 'react-i18next'

import deCommon from './locales/de/common.json'
import enCommon from './locales/en/common.json'

export const defaultNS = 'common'
export const supportedLanguages = ['en', 'de'] as const
export type Language = (typeof supportedLanguages)[number]
export const LANGUAGE_STORAGE_KEY = 'lf-lang'

export const resources = {
  en: { common: enCommon },
  de: { common: deCommon },
} as const

void i18n
  .use(LanguageDetector)
  .use(initReactI18next)
  .init({
    resources,
    defaultNS,
    ns: [defaultNS],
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
