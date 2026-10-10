import { useTranslation } from 'react-i18next'

import en from './locales/en.json'

const FRACTIONS = new Map([
  [0.125, '1/8'],
  [0.25, '1/4'],
  [0.5, '1/2'],
])

/** A challenge rating as printed: 0.5 is "1/2". */
export function formatCr(cr: number): string {
  return FRACTIONS.get(cr) ?? String(cr)
}

/** A book's title from its file name: without folders and the `.pdf` extension. */
export function bookTitle(sourcePdf: string): string {
  const name = sourcePdf.split(/[/\\]/).pop() ?? sourcePdf
  return name.replace(/\.pdf$/i, '') || sourcePdf
}

type Kind = keyof typeof en.kinds
type Stage = keyof typeof en.stages

const isKind = (kind: string): kind is Kind => Object.hasOwn(en.kinds, kind)
const isStage = (stage: string): stage is Stage => Object.hasOwn(en.stages, stage)

/** An entity kind in the interface language; kinds this version doesn't know stay as they are. */
export function useKindLabel(): (kind: string) => string {
  const { t } = useTranslation('rag')
  return (kind) => (isKind(kind) ? t(`kinds.${kind}`) : kind)
}

/** How a lookup matched (`exact`, `fuzzy`, …), in the interface language. */
export function useStageLabel(): (stage: string) => string {
  const { t } = useTranslation('rag')
  return (stage) => (isStage(stage) ? t(`stages.${stage}`) : stage)
}
