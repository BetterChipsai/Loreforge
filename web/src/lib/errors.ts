import { useTranslation } from 'react-i18next'

import { ApiRequestError } from '@/api/client'
import en from '@/i18n/locales/en/common.json'

type ErrorKey = keyof typeof en.errors

function isErrorKey(code: string): code is ErrorKey {
  return Object.hasOwn(en.errors, code)
}

/** A request failure, reduced to what forms show: a localized message and the field at fault. */
export interface FormError {
  message: string
  field: string | undefined
}

/** Maps any thrown error to a localized message (by the server's stable error code). */
export function useErrorMessage(): (error: unknown) => FormError {
  const { t } = useTranslation()
  return (error: unknown) => {
    if (error instanceof ApiRequestError) {
      const key: ErrorKey = isErrorKey(error.code) ? error.code : 'unknown'
      return { message: t(`errors.${key}`), field: error.field }
    }
    return { message: t('errors.unknown'), field: undefined }
  }
}
