import { createContext } from 'react'

/**
 * Where a rich-text editor reports the images it is uploading: `+n` as they start, `-n` once they
 * are in its text (or turned away). An editor unmounted meanwhile drops them, so the page editor
 * waits for them before leaving, and the sheet editor keeps their tab mounted.
 */
export const UploadingContext = createContext<(change: number) => void>(() => undefined)
