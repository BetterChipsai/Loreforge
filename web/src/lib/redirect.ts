/**
 * Only same-app paths are allowed as post-login destinations, so a crafted `?redirect=` can never
 * send someone to another site (`//evil.example`, `/\evil.example`, `https://…`).
 */
export function safeRedirect(target: string | undefined): string {
  if (!target || !target.startsWith('/') || target.startsWith('//') || target.startsWith('/\\')) return '/'
  return target
}
