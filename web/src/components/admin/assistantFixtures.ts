/** Test helpers for the Assistant's card on Admin → Modules (ADR-155). Only tests import this file. */
import type { AssistantModule } from '@/api/assistantModule'

export const SENTINEL_KEY = 'sk-ant-SENTINEL-4f9c2e71d8b3a605'

/** The module as a base install with no model server and no cloud key: nothing is set up. */
export function assistantModule(
  overrides: {
    enabled?: boolean
    available?: boolean
    provider?: AssistantModule['provider']
    local?: Partial<AssistantModule['local']>
    cloud?: Partial<AssistantModule['cloud']>
  } = {},
): AssistantModule {
  return {
    enabled: overrides.enabled ?? false,
    available: overrides.available ?? false,
    provider: overrides.provider ?? 'none',
    local: { source: 'none', model: 'qwen2.5:14b-instruct-q4_K_M', numCtx: 16384, ...overrides.local },
    cloud: {
      allowed: true,
      enabled: false,
      keySet: false,
      model: 'claude-opus-5-5',
      modelChoices: ['claude-opus-5-5', 'claude-sonnet-5-5', 'claude-haiku-5-5'],
      includeSourcebooks: false,
      dailyTokenCeiling: 2_000_000,
      state: 'off',
      budgetTokens: 32768,
      ...overrides.cloud,
    },
  }
}

/** A hand-set Ollama that answers, with the model downloaded. */
export const handSetLocal: Partial<AssistantModule['local']> = {
  source: 'env',
  host: 'ollama.lan:11434',
  reachable: true,
  version: '0.40.17',
  toolsSupported: true,
  modelReady: true,
}
