import '@/i18n'

import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import type { PageView } from '@/api/content'
import { resources } from '@/i18n'

import { kindMeta } from '../meta'
import { kindModule } from '../registry'
import type { SheetData } from '../sheet'
import { CharacterSubtitle } from './Subtitle'

const page: PageView = {
  id: 'p',
  universe: { id: 'u', name: 'U' },
  kind: 'character',
  title: 'Durnan',
  slug: 'durnan',
}

function subtitleText(sheet: SheetData): string | null {
  const { container } = render(<CharacterSubtitle page={page} sheet={sheet} />)
  return container.firstElementChild ? container.textContent : null
}

describe('character subtitle', () => {
  it('shows the epithet and pronunciation under the title', () => {
    expect(
      subtitleText({
        naming: { epithet: { value: 'the Wanderer' }, pronunciation: { value: 'DUR-nan' } },
      }),
    ).toBe('the Wanderer · DUR-nan')
  })

  it('shows whichever of the two the viewer received', () => {
    expect(subtitleText({ naming: { epithet: { value: 'the Wanderer' } } })).toBe('the Wanderer')
    // A hidden epithet is simply absent from the projected sheet.
    expect(subtitleText({ naming: { pronunciation: { value: 'DUR-nan' } } })).toBe('DUR-nan')
  })

  it('renders nothing without either, or with only other names', () => {
    expect(subtitleText({})).toBeNull()
    expect(subtitleText({ naming: { givenName: { value: 'Durnan' }, epithet: { value: '  ' } } })).toBeNull()
    // DMs also receive audience-only slots; those have no value to show.
    expect(subtitleText({ naming: { epithet: { audience: { kind: 'dm' } } } })).toBeNull()
  })

  it('is registered with the character module', () => {
    expect(kindModule('character').Subtitle).toBe(CharacterSubtitle)
    expect(kindModule('character').infobox).toBe('quickFacts')
  })
})

describe('character labels', () => {
  const field = (group: string, key: string) => {
    const found = kindMeta('character')
      .groups.find((candidate) => candidate.key === group)
      ?.fields.find((candidate) => candidate.key === key)
    if (!found) throw new Error(`${group}.${key} is missing`)
    return found
  }

  for (const language of ['en', 'de'] as const) {
    it(`${language}: trait and alignment labels are distinct, so typed labels map back to one key`, () => {
      const fields = resources[language].kinds.character.fields as Record<
        string,
        { options?: Record<string, string> }
      >
      for (const [group, key] of [
        ['personality', 'traits'],
        ['quickFacts', 'alignment'],
        ['quickFacts', 'characterType'],
        ['quickFacts', 'status'],
      ] as const) {
        const options = field(group, key).options ?? []
        const labels = options.map((option) => fields[key]?.options?.[option]?.toLowerCase())
        expect(new Set(labels).size, `${language} ${key}`).toBe(options.length)
      }
    })
  }

  it('ships about 150 curated traits and allows custom ones', () => {
    const traits = field('personality', 'traits')
    expect(traits.type).toBe('multiSelect')
    expect(traits.custom).toBe(true)
    expect(traits.options?.length).toBeGreaterThanOrEqual(140)
  })
})
