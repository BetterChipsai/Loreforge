import '@/i18n'

import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { describe, expect, it, vi } from 'vitest'

import type { Tool } from './drawing'
import { ToolSwitch } from './ToolSwitch'

function Switch({ onChange }: { onChange: (tool: Tool) => void }) {
  const [tool, setTool] = useState<Tool>('pin')
  return (
    <ToolSwitch
      value={tool}
      onChange={(next) => {
        setTool(next)
        onChange(next)
      }}
    />
  )
}

describe('ToolSwitch', () => {
  it('offers the four tools as one named group, each named once', () => {
    render(<ToolSwitch value="pin" onChange={vi.fn()} />)
    expect(screen.getByRole('group', { name: 'Tool' })).toBeInTheDocument()
    const names = screen.getAllByRole('radio').map((radio) => radio.getAttribute('name'))
    expect(new Set(names).size).toBe(1)
    for (const name of ['Pin', 'Polygon', 'Rectangle', 'Circle']) {
      expect(screen.getByRole('radio', { name })).toBeInTheDocument()
    }
    expect(screen.getByRole('radio', { name: 'Pin' })).toBeChecked()
    // The visible text too.
    expect(screen.getByText('Rectangle', { ignore: '.sr-only' })).toBeVisible()
  })

  it('chooses a tool by click, and moves between them with the arrow keys', async () => {
    const user = userEvent.setup()
    const onChange = vi.fn()
    render(<Switch onChange={onChange} />)
    await user.click(screen.getByRole('radio', { name: 'Polygon' }))
    expect(onChange).toHaveBeenLastCalledWith('polygon')
    expect(screen.getByRole('radio', { name: 'Polygon' })).toHaveFocus()
    await user.keyboard('{ArrowRight}')
    expect(onChange).toHaveBeenLastCalledWith('rectangle')
    expect(screen.getByRole('radio', { name: 'Rectangle' })).toBeChecked()
    await user.keyboard('{ArrowRight}')
    expect(screen.getByRole('radio', { name: 'Circle' })).toBeChecked()
    await user.keyboard('{ArrowLeft}{ArrowLeft}{ArrowLeft}')
    expect(onChange).toHaveBeenLastCalledWith('pin')
    expect(screen.getByRole('radio', { name: 'Pin' })).toHaveFocus()
  })
})
