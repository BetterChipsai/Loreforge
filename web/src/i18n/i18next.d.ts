import 'i18next'

import type ragEn from '@/modules/rag/locales/en.json'

import type { defaultNS, resources } from './index'

declare module 'i18next' {
  interface CustomTypeOptions {
    defaultNS: typeof defaultNS
    // Optional modules add their namespace at runtime (Sourcebooks: `rag`); typed here only.
    resources: (typeof resources)['en'] & { rag: typeof ragEn }
  }
}
