import { describe, expect, it } from 'vitest'

import { ragResources } from './i18n'

type Tree = { [key: string]: string | Tree }

function flatten(tree: Tree, prefix = ''): Map<string, string> {
  const entries = new Map<string, string>()
  for (const [key, value] of Object.entries(tree)) {
    const path = prefix ? `${prefix}.${key}` : key
    if (typeof value === 'string') entries.set(path, value)
    else for (const [k, v] of flatten(value, path)) entries.set(k, v)
  }
  return entries
}

describe('the Sourcebooks locales', () => {
  const en = flatten(ragResources.en)
  const de = flatten(ragResources.de)

  it('define exactly the same keys in English and German', () => {
    expect([...de.keys()].sort()).toEqual([...en.keys()].sort())
  })

  it('have no empty strings', () => {
    for (const [key, value] of [...en, ...de]) expect(value.trim(), key).not.toBe('')
  })

  it('use the same interpolation variables in both languages', () => {
    const vars = (text: string) => [...text.matchAll(/{{\s*(\w+)\s*}}/g)].map((m) => m[1]).sort()
    for (const [key, value] of en) expect(vars(de.get(key) ?? ''), key).toEqual(vars(value))
  })

  it('name the module Sourcebooks and Quellenbücher', () => {
    expect(en.get('name')).toBe('Sourcebooks')
    expect(de.get('name')).toBe('Quellenbücher')
  })
})
