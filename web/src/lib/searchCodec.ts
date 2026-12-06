/**
 * The router's search codec. The default one JSON-parses every value and writes the parsed
 * result back, so `state=1e3` became `1000`, `1.50` became `1.5` and a 20 digit number lost
 * precision. That is harmless for a page's own filters and fatal for the query of an OAuth
 * authorization request (ADR-151), which the server must see byte for byte: a client compares the
 * `state` it gets back with the one it sent, and a request may repeat a key (`resource`, RFC 8707).
 *
 * Reading: a value is JSON only when writing it back gives the same text, and the plain string
 * otherwise. A key that repeats becomes an array of its raw strings.
 * Writing: strings are always written raw (so the string '123' is never quoted); an array of
 * strings becomes a repeated key; numbers, booleans, null and other objects are JSON.
 *
 * So parsing then writing gives back the keys and values it read. The cost: a string the app
 * writes that reads as JSON ('123', 'true', 'null') comes back as that JSON value. Route search
 * schemas therefore hold ids, paths and literals; a free-text parameter needs z.coerce.string().
 */
function losslessJson(text: string): unknown {
  const value: unknown = JSON.parse(text)
  if (typeof value === 'string' || JSON.stringify(value) !== text) throw new Error('not canonical')
  return value
}

function readValue(text: string): unknown {
  try {
    return losslessJson(text)
  } catch {
    return text
  }
}

export function parseSearch(searchStr: string): Record<string, unknown> {
  const params = new URLSearchParams(searchStr.startsWith('?') ? searchStr.slice(1) : searchStr)
  const result: Record<string, unknown> = Object.create(null) as Record<string, unknown>
  for (const key of new Set(params.keys())) {
    const all = params.getAll(key)
    result[key] = all.length > 1 ? all : readValue(all[0] ?? '')
  }
  return result
}

export function stringifySearch(search: Record<string, unknown>): string {
  const params = new URLSearchParams()
  for (const [key, value] of Object.entries(search)) {
    if (value === undefined) continue
    if (typeof value === 'string') params.append(key, value)
    else if (Array.isArray(value) && value.length > 1 && value.every((v) => typeof v === 'string')) {
      for (const item of value) params.append(key, item)
    } else {
      try {
        params.append(key, JSON.stringify(value))
      } catch {
        params.append(key, '')
      }
    }
  }
  const text = params.toString()
  return text ? `?${text}` : ''
}
