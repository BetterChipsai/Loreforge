/**
 * Whether the server offers app connections on this address: only over https or on this computer
 * (ADR-151). The page is served from `PUBLIC_URL`, so its own address says it.
 */
export const connectionsOffered = (where: Pick<Location, 'protocol' | 'hostname'> = window.location) =>
  where.protocol === 'https:' || ['localhost', '127.0.0.1', '[::1]', '::1'].includes(where.hostname)
