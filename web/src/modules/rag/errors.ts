import { useTranslation } from 'react-i18next'

import common from '@/i18n/locales/en/common.json'

import { ApiRequestError } from './api/client'
import en from './locales/en.json'

type RagCode = keyof typeof en.errors
type CommonCode = keyof typeof common.errors

const isRagCode = (code: string): code is RagCode => Object.hasOwn(en.errors, code)
const isCommonCode = (code: string): code is CommonCode => Object.hasOwn(common.errors, code)

/**
 * Maps a failed request to a message: the module's own wording for its error codes (the common
 * ones talk about images and backups), otherwise the app's message for the code.
 */
export function useRagErrorMessage(): (error: unknown) => string {
  const { t } = useTranslation('rag')
  const { t: tc } = useTranslation()
  return (error) => {
    if (error instanceof ApiRequestError) {
      if (isRagCode(error.code)) return t(`errors.${error.code}`)
      if (isCommonCode(error.code)) return tc(`errors.${error.code}`)
    }
    return tc('errors.unknown')
  }
}

/** The command that starts the module manager (docker-compose.yml, profile `modules`). */
export const START_MANAGER = 'docker compose --profile modules up -d --build'

/** Why starting an install or uninstall failed. */
export function useInstallErrorMessage(): (error: unknown) => string {
  const { t } = useTranslation('rag')
  const generic = useRagErrorMessage()
  return (error) => {
    if (error instanceof ApiRequestError) {
      if (error.status === 409 && error.code === 'busy') return t('install.busy')
      if (error.status === 503) return t('install.managerUnavailable')
    }
    return generic(error)
  }
}

/** Why a book upload (its check or the upload itself) was refused, by the server's answer. */
export function useUploadErrorMessage(): (error: unknown) => string {
  const { t } = useTranslation('rag')
  const generic = useRagErrorMessage()
  return (error) => {
    if (error instanceof ApiRequestError) {
      if (error.status === 409 && error.code === 'invalid_upload') return t('upload.exists')
      if (error.status === 400 && error.code === 'invalid_upload') return t('upload.invalid')
      if (error.status === 413) return t('errors.upload_too_large')
      if (error.status === 415) return t('upload.notPdf')
      if (error.status === 429) return t('upload.queueFull')
      if (error.status === 503) return t('upload.unavailable')
    }
    return generic(error)
  }
}
