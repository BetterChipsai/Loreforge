import { render } from '@testing-library/react'
import { describe, expect, it } from 'vitest'

import * as disabled from './disabled'
import * as real from './index'

describe('the stand-in for builds without Sourcebooks', () => {
  it('exports the same names as the module', () => {
    expect(Object.keys(disabled).sort()).toEqual(Object.keys(real).sort())
  })

  it('is switched off and renders nothing', () => {
    expect(real.ragEnabled).toBe(true)
    expect(disabled.ragEnabled).toBe(false)
    const { container } = render(
      <>
        <disabled.RagNavLink onNavigate={() => undefined} />
        <disabled.RagPage />
        <disabled.RagStepCard step={{ tool: 'lookup_rules' }} />
        <disabled.RagModuleCard />
        <disabled.AssistantInstaller source="none" />
      </>,
    )
    expect(container).toBeEmptyDOMElement()
  })

  it('has nothing to forget on sign-out', () => {
    sessionStorage.setItem('loreforge.viewAs', 'kept')
    disabled.forgetRagTab()
    expect(sessionStorage.getItem('loreforge.viewAs')).toBe('kept')
    sessionStorage.clear()
  })
})
