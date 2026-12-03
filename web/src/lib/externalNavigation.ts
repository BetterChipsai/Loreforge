const LOOPBACK_HOSTS = new Set(['localhost', '127.0.0.1', '[::1]'])

/** Whether a URL is somewhere an app may be sent back to: https, or http on this computer. */
export function isClientRedirect(value: string): boolean {
  let url: URL
  try {
    url = new URL(value)
  } catch {
    return false
  }
  if (url.username || url.password) return false
  if (url.protocol === 'https:') return true
  return url.protocol === 'http:' && LOOPBACK_HOSTS.has(url.hostname)
}

/**
 * Leaves the app for a connecting client's redirect. Only ever called with a URL the server
 * returned; this is a second line of defence against a scheme that runs code or a plain-http host.
 * Replaces the history entry so Back doesn't return to a spent consent screen. Returns whether it
 * navigated.
 */
export function goToClient(value: string): boolean {
  if (!isClientRedirect(value)) return false
  window.location.replace(value)
  return true
}
