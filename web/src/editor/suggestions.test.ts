import { Editor } from '@tiptap/core'
import { afterEach, describe, expect, it } from 'vitest'

import { buildExtensions } from './extensions'
import { mentionItems, slashItems } from './suggestions'

let editor: Editor | null = null
afterEach(() => editor?.destroy())

const tower = { id: '0192a0b1-7c2d-7e3f-8a4b-5c6d7e8f9a0b', title: 'Tower' }

describe('the mention picker', () => {
  it('offers to create a page only when no page has exactly that title', () => {
    expect(mentionItems('tower', [tower])).toEqual([{ kind: 'page', hit: tower }])
    expect(mentionItems('Tow', [tower])).toEqual([
      { kind: 'page', hit: tower },
      { kind: 'create', title: 'Tow' },
    ])
    expect(mentionItems('  Old mill ', [])).toEqual([{ kind: 'create', title: 'Old mill' }])
  })

  it('offers nothing for an empty or overlong query', () => {
    expect(mentionItems('   ', [])).toEqual([])
    expect(mentionItems('x'.repeat(201), [])).toEqual([])
  })

  it('closes a [[ link at ]]', () => {
    editor = new Editor({ extensions: buildExtensions() })
    const plugin = editor.state.plugins.find((candidate) =>
      (candidate as unknown as { key: string }).key.startsWith('pageMentionBrackets$'),
    )
    const active = () => (plugin?.getState(editor!.state) as { active: boolean }).active
    editor.commands.insertContent('See [[Old mill')
    expect(active()).toBe(true)
    editor.commands.insertContent(']]')
    expect(active()).toBe(false)
  })
})

describe('the slash menu', () => {
  const names: Record<string, string> = { secret: 'Geheim', heading2: 'Überschrift', table: 'Tabelle' }
  const name = (key: string) => names[key] ?? key

  it('matches command keys and translated names, ignoring case', () => {
    expect(slashItems('sec', name).map((command) => command.key)).toEqual(['secret'])
    expect(slashItems('geh', name).map((command) => command.key)).toEqual(['secret'])
    expect(slashItems('ÜBER', name).map((command) => command.key)).toEqual(['heading2'])
    expect(slashItems('', name)).toHaveLength(10)
    expect(slashItems('nothing like it', name)).toEqual([])
  })
})

describe('links', () => {
  it('refuse anything but http, https and mailto', () => {
    editor = new Editor({ extensions: buildExtensions(), content: '<p>click</p>' })
    editor.commands.selectAll()
    expect(editor.commands.setLink({ href: 'javascript:alert(1)' })).toBe(false)
    expect(editor.commands.setLink({ href: 'data:text/html,hi' })).toBe(false)
    expect(JSON.stringify(editor.getJSON())).not.toContain('link')
    expect(editor.commands.setLink({ href: 'https://example.com' })).toBe(true)
  })

  it('drop unsafe addresses from pasted HTML', () => {
    editor = new Editor({
      extensions: buildExtensions(),
      content: '<p><a href="javascript:alert(1)">bad</a> <a href="mailto:dm@example.com">mail</a></p>',
    })
    const marks = JSON.stringify(editor.getJSON())
    expect(marks).not.toContain('javascript')
    expect(marks).toContain('mailto:dm@example.com')
  })
})
