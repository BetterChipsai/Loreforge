const PLACEHOLDER = '__LOREFORGE_NONCE__'

/**
 * Reads the per-request CSP nonce the server writes into `<meta name="csp-nonce">` (ADR-032).
 * Returns undefined in the Vite dev server, where the placeholder is not replaced.
 */
export function readCspNonce(doc: Document = document): string | undefined {
  const value = doc.querySelector<HTMLMetaElement>('meta[name="csp-nonce"]')?.content
  if (!value || value === PLACEHOLDER) return undefined
  return value
}
