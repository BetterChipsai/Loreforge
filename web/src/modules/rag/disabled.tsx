import type { ReactNode } from 'react'

import type * as Module from './index'

/**
 * The stand-in for `@rag-module` in builds without the Sourcebooks module (vite.config.ts): the
 * same names as `index.tsx`, inert. It imports nothing from the module at runtime, so none of the
 * module's code reaches the bundle; `satisfies` keeps the two in step.
 */
const disabled = {
  ragEnabled: false,
  forgetRagTab: (): void => undefined,
  RagNavLink: (): ReactNode => null,
  RagPage: (): ReactNode => null,
  RagStepCard: (): ReactNode => null,
  RagModuleCard: (): ReactNode => null,
  AssistantInstaller: (): ReactNode => null,
} satisfies typeof Module

export const {
  ragEnabled,
  forgetRagTab,
  RagNavLink,
  RagPage,
  RagStepCard,
  RagModuleCard,
  AssistantInstaller,
}: typeof Module = disabled
