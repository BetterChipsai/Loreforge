import { parseSearchWith, stringifySearchWith } from '@tanstack/react-router'

/**
 * Reads a search value as JSON only when writing it back gives the same text, and as the plain
 * string otherwise. The router's default codec JSON-parses every value and writes the parsed
 * result back, so `state=1e3` became `1000`, `1.50` became `1.5` and a 20 digit number lost
 * precision. That is harmless for a page's own filters and fatal for the query of an OAuth
 * authorization request (ADR-151), which the server must see byte for byte: a client compares the
 * `state` it gets back with the one it sent.
 *
 * Throwing leaves the value a string in `parseSearchWith`, and in `stringifySearchWith` a string
 * the parser throws on is written as it is, so strings round-trip and numbers, booleans and
 * objects that canonical JSON already writes the same way keep their type.
 */
function losslessJson(text: string): unknown {
  const value: unknown = JSON.parse(text)
  if (typeof value === 'string' || JSON.stringify(value) !== text) throw new Error('not canonical')
  return value
}

export const parseSearch = parseSearchWith(losslessJson)
export const stringifySearch = stringifySearchWith(JSON.stringify, losslessJson)
