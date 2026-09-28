import { describe, expect, it } from 'vitest'

import { resources } from './index'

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

describe('locales', () => {
  // Every namespace: common UI copy, the kinds' files and the relation catalogue.
  const en = flatten(resources.en)
  const de = flatten(resources.de)

  it('English and German define exactly the same keys', () => {
    expect([...de.keys()].sort()).toEqual([...en.keys()].sort())
  })

  it('has no empty strings', () => {
    for (const [key, value] of [...en, ...de]) expect(value.trim(), key).not.toBe('')
  })

  it('uses the same interpolation variables in both languages', () => {
    const vars = (text: string) => [...text.matchAll(/{{\s*(\w+)\s*}}/g)].map((m) => m[1]).sort()
    for (const [key, value] of en) expect(vars(de.get(key) ?? ''), key).toEqual(vars(value))
  })
})
