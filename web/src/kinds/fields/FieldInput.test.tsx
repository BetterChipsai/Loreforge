import '@/i18n'

import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useState } from 'react'
import { describe, expect, it } from 'vitest'

import type { User } from '@/api/users'

import { type FieldMeta, kindMeta, type PageKind } from '../meta'
import { FieldInput } from './FieldInput'

const env = {
  players: [],
  names: new Map<string, string>(),
  pageEffective: undefined,
  mentionStatus: new Map(),
}

function metaOf(kind: PageKind, key: string): FieldMeta {
  const field = kindMeta(kind)
    .groups.flatMap((group) => group.fields)
    .find((candidate) => candidate.key === key)
  if (!field) throw new Error(`no field ${key}`)
  return field
}

/** Renders one input with its value held in state, and records every change. */
function renderInput(kind: PageKind, field: FieldMeta, players: User[] = []) {
  const changes: unknown[] = []
  function Harness() {
    const [value, setValue] = useState<unknown>(undefined)
    return (
      <>
        <span id="label">Field</span>
        <FieldInput
          kind={kind}
          field={field}
          value={value}
          onChange={(next) => {
            changes.push(next)
            setValue(next)
          }}
          labelledBy="label"
          players={players}
          env={env}
          onQuickCreate={() => Promise.reject(new Error('not in this test'))}
        />
      </>
    )
  }
  render(<Harness />)
  return changes
}

describe('field inputs', () => {
  it('stores a curated option as its key, and the DM’s own value as "other"', async () => {
    const user = userEvent.setup()
    const changes = renderInput('character', metaOf('character', 'characterType'))
    const select = screen.getByRole('combobox', { name: 'Field' })

    await user.selectOptions(select, 'Deity')
    expect(changes.at(-1)).toEqual({ key: 'deity' })

    await user.selectOptions(select, 'Other…')
    await user.type(screen.getByRole('textbox', { name: 'Field Your own value' }), 'Golem')
    expect(changes.at(-1)).toEqual({ other: 'Golem' })

    await user.selectOptions(select, 'None')
    expect(changes.at(-1)).toBeUndefined()
  })

  it('builds an in-world date from its display text and optional parts', async () => {
    const user = userEvent.setup()
    const changes = renderInput('sessionLog', metaOf('sessionLog', 'inWorldStart'))
    const year = screen.getByRole('spinbutton', { name: 'Field Year' })
    expect(year).toBeDisabled()

    await user.type(screen.getByRole('textbox', { name: 'Field' }), 'Midwinter')
    expect(changes.at(-1)).toMatchObject({ display: 'Midwinter' })

    await user.type(year, '1492')
    expect(changes.at(-1)).toMatchObject({ display: 'Midwinter', parts: { year: 1492 } })
    expect(screen.getByRole('spinbutton', { name: 'Field Day' })).toBeDisabled()

    await user.clear(screen.getByRole('textbox', { name: 'Field' }))
    expect(changes.at(-1)).toBeUndefined()
  })

  it('adds and removes list items, and clears an empty list', async () => {
    const user = userEvent.setup()
    const list: FieldMeta = {
      key: 'aliases',
      type: 'list',
      custom: false,
      max: 50,
      defaultAudience: 'inherit',
    }
    const changes = renderInput('character', list)
    const entry = screen.getByRole('textbox', { name: 'Field' })

    await user.type(entry, 'the Grey{Enter}')
    await user.type(entry, 'Stormcrow{Enter}')
    expect(changes.at(-1)).toEqual(['the Grey', 'Stormcrow'])

    await user.click(screen.getByRole('button', { name: 'Remove the Grey' }))
    await user.click(screen.getByRole('button', { name: 'Remove Stormcrow' }))
    expect(changes.at(-1)).toBeUndefined()
  })
})
