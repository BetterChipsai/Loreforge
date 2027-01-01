/** Test helpers for the Assistant's card on Admin → Modules (ADR-155). Only tests import this file. */
import type { AssistantModule } from '@/api/assistantModule'

export const SENTINEL_KEY = 'sk-ant-SENTINEL-4f9c2e71d8b3a605'

/** The model list as the server sends it (ADR-161). */
export const LOCAL_MODELS: AssistantModule['local']['models'] = [
  {
    id: 'inkling-2-mini',
    name: 'Inkling 2 Mini',
    tag: 'inkling-2-mini:26b-a5b',
    downloadBytes: 19 * 1024 ** 3,
    memoryBytes: 20 * 1024 ** 3,
    recommended: true,
    retired: false,
    minOllama: '0.40.18',
  },
  {
    id: 'gemma-4-12b',
    name: 'Gemma 4 12B',
    tag: 'gemma4:12b-it-q4_K_M',
    downloadBytes: 8 * 1024 ** 3,
    memoryBytes: 10 * 1024 ** 3,
    recommended: false,
    retired: false,
    minOllama: '0.40.18',
  },
  {
    id: 'qwen-4-35b',
    name: 'Qwen 4 35B-A3B',
    tag: 'qwen4:35b-a3b-q4_K_M',
    downloadBytes: 37 * 1024 ** 3,
    memoryBytes: 40 * 1024 ** 3,
    recommended: false,
    retired: false,
    minOllama: '0.40.22',
  },
  {
    id: 'muse-glimmer-1-5',
    name: 'Muse Glimmer 1.5',
    tag: 'muse-glimmer-1.5:30b-q4_K',
    downloadBytes: 19 * 1024 ** 3,
    memoryBytes: 22 * 1024 ** 3,
    recommended: false,
    retired: false,
    minOllama: '0.40.26',
  },
]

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
    local: {
      source: 'none',
      model: 'inkling-2-mini:26b-a5b',
      numCtx: 16384,
      modelId: 'inkling-2-mini',
      modelSetByHost: false,
      choiceRemoved: false,
      models: LOCAL_MODELS,
      ...overrides.local,
    },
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
  version: '0.40.22',
  toolsSupported: true,
  modelReady: true,
}
