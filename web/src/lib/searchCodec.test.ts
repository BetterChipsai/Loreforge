import { describe, expect, it } from 'vitest'

import { router } from '@/app/router'

import { parseSearch, stringifySearch } from './searchCodec'

const roundTrip = (query: string) => stringifySearch(parseSearch(query))

describe('the router search codec', () => {
  it('writes back exactly the values an authorization request carries', () => {
    for (const state of [
      '1e3',
      '1.50',
      '12345678901234567890',
      '"quoted"',
      '[1, 2]',
      '0x10',
      '007',
      'aGVsbG8',
    ]) {
      const query = `?client_id=abc&state=${encodeURIComponent(state)}`
      // Spelling may differ (a space is `+` or `%20`); what the server decodes may not.
      expect(new URLSearchParams(roundTrip(query)).get('state'), state).toBe(state)
      expect(parseSearch(query).state, state).toBe(state)
    }
  })

  it('still reads values that canonical JSON writes the same way as their type', () => {
    expect(parseSearch('?new=1&on=true&off=false&none=null&ids=[1,2]')).toEqual({
      new: 1,
      on: true,
      off: false,
      none: null,
      ids: [1, 2],
    })
    expect(roundTrip('?new=1&on=true')).toBe('?new=1&on=true')
  })

  it('keeps strings and other types apart when writing', () => {
    expect(stringifySearch({ n: 1, s: 'plain', t: true })).toBe('?n=1&s=plain&t=true')
  })

  it('writes numeric-looking strings raw, without quotes', () => {
    expect(stringifySearch({ x: '123' })).toBe('?x=123')
    expect(stringifySearch({ x: 'true' })).toBe('?x=true')
  })

  it('passes a repeated key on as it came', () => {
    expect(parseSearch('?resource=a&resource=b')).toEqual({ resource: ['a', 'b'] })
    expect(roundTrip('?resource=https%3A%2F%2Fa&resource=https%3A%2F%2Fb')).toBe(
      '?resource=https%3A%2F%2Fa&resource=https%3A%2F%2Fb',
    )
    expect(roundTrip('?n=1&n=2')).toBe('?n=1&n=2')
  })

  it('is the codec of the application router', () => {
    expect(router.options.parseSearch).toBe(parseSearch)
    expect(router.options.stringifySearch).toBe(stringifySearch)
  })
})
