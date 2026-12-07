import { describe, expect, it } from 'vitest'

import { sourcebooksSearch } from './sourcebooksSearch'

describe('the Sourcebooks search', () => {
  it('accepts a valid entity id', () => {
    expect(sourcebooksSearch.parse({ entity: 'ash-wyrmling-1' })).toEqual({ entity: 'ash-wyrmling-1' })
  })

  it('drops an invalid one', () => {
    expect(sourcebooksSearch.parse({ entity: 'Bad_Id!' }).entity).toBeUndefined()
    expect(sourcebooksSearch.parse({ entity: '-x' }).entity).toBeUndefined()
    expect(sourcebooksSearch.parse({ entity: 'a'.repeat(201) }).entity).toBeUndefined()
  })

  it('accepts a query and drops an empty or 201-character one', () => {
    expect(sourcebooksSearch.parse({ q: ' ash wyrmling ' }).q).toBe('ash wyrmling')
    expect(sourcebooksSearch.parse({ q: '   ' }).q).toBeUndefined()
    expect(sourcebooksSearch.parse({ q: 'x'.repeat(201) }).q).toBeUndefined()
    expect(sourcebooksSearch.parse({ q: 'x'.repeat(200) }).q).toHaveLength(200)
  })

  it('takes nothing at all', () => {
    expect(sourcebooksSearch.parse({})).toEqual({})
  })
})
