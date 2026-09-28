import '@/i18n'

import { render, screen } from '@testing-library/react'
import i18n from 'i18next'
import { Mountain } from 'lucide-react'
import { afterEach, describe, expect, it } from 'vitest'

import type { PageView } from '@/api/content'

import { kindMeta } from '../meta'
import { kindModule } from '../registry'
import type { SheetData } from '../sheet'
import { RegionSubtitle } from './Subtitle'

function renderSubtitle(sheet: SheetData) {
  // Rendered the way the page header renders any kind's subtitle, through the registry.
  const Subtitle = kindModule('region').Subtitle
  if (!Subtitle) throw new Error('regions have a subtitle')
  return render(<Subtitle page={{} as PageView} sheet={sheet} />)
}

describe('the region module', () => {
  afterEach(async () => {
    await i18n.changeLanguage('en')
  })

  it('keeps its icon and puts the quick facts in the infobox', () => {
    const module = kindModule('region')
    expect(module.icon).toBe(Mountain)
    expect(module.infobox).toBe('quickFacts')
    expect(kindMeta('region').groups[0]?.key).toBe('quickFacts')
    expect(module.Subtitle).toBe(RegionSubtitle)
    expect(module.primaryGroups).toBeUndefined()
  })

  it('shows the type and the pronunciation under the title', () => {
    renderSubtitle({
      quickFacts: {
        regionType: { value: { key: 'kingdomNation' } },
        pronunciation: { value: 'AL-der-moor' },
      },
    })
    expect(screen.getByText('Kingdom or nation · Pronounced AL-der-moor')).toBeInTheDocument()
  })

  it("shows the DM's own type as written, and translates the rest", async () => {
    await i18n.changeLanguage('de')
    renderSubtitle({
      quickFacts: {
        regionType: { value: { other: 'Floating isles' } },
        pronunciation: { value: 'SKAI-eils' },
      },
    })
    expect(screen.getByText('Floating isles · Gesprochen SKAI-eils')).toBeInTheDocument()
  })

  it('shows whichever part the viewer may see', () => {
    // A hidden slot is absent from the sheet the server sends (INV-4).
    const { unmount } = renderSubtitle({ quickFacts: { pronunciation: { value: 'AL-der-moor' } } })
    expect(screen.getByText('Pronounced AL-der-moor')).toBeInTheDocument()
    unmount()
    renderSubtitle({ quickFacts: { regionType: { value: { key: 'swampMarsh' } } } })
    expect(screen.getByText('Swamp or marsh')).toBeInTheDocument()
  })

  it('renders nothing when neither is visible or set', () => {
    for (const sheet of [{}, { quickFacts: { population: { value: 'about 40,000' } } }] as SheetData[]) {
      const { container, unmount } = renderSubtitle(sheet)
      expect(container).toBeEmptyDOMElement()
      unmount()
    }
    // An audience-only slot (the DM's view of an empty field) shows nothing either.
    const { container } = renderSubtitle({
      quickFacts: { pronunciation: { audience: { kind: 'dm' } } },
    })
    expect(container).toBeEmptyDOMElement()
  })
})
