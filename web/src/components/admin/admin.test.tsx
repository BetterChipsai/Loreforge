import '@/i18n'

import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import type { ReactNode } from 'react'
import { beforeEach, describe, expect, it, vi } from 'vitest'

import type { Instance } from '@/api/admin'
import { formatBytes } from '@/lib/bytes'

import { BackupPage } from './BackupPage'
import { SettingsPage } from './SettingsPage'

const GET = vi.hoisted(() => vi.fn())
vi.mock('@/api/client', async (original) => ({
  ...(await original<typeof import('@/api/client')>()),
  fetchClient: { GET },
}))
vi.mock('@/api/viewer', () => ({
  useViewerScope: () => ({ key: 'dm', headers: {}, isDm: true, viewingAs: null }),
}))

const instance: Instance = {
  version: '0.1.0',
  publicUrl: 'https://wiki.example.com',
  tls: true,
  dataDir: '/data',
  maxUploadMb: 20,
  maxMapUploadMb: 200,
  sessionTtlDays: 30,
  trustedProxies: 1,
  updateCheck: 'manual',
  assistantProvider: 'none',
  storage: { databaseBytes: 5 * 1024 * 1024, assetsBytes: 1536, mapsBytes: 3 * 1024 ** 3 },
  counts: { dms: 1, players: 4, deactivated: 1, universes: 2, pages: 120, maps: 3, assets: 40 },
}

function wrap(children: ReactNode) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } })
  return <QueryClientProvider client={client}>{children}</QueryClientProvider>
}

function fact(label: string) {
  const term = screen.getByText(label, { selector: 'dt' })
  return term.nextElementSibling?.textContent
}

describe('the settings page', () => {
  beforeEach(() => {
    GET.mockReset()
  })

  it('lists the settings with the variable that sets each, and the disk use', async () => {
    GET.mockResolvedValue({ data: instance, response: { ok: true, status: 200 } as Response })
    render(wrap(<SettingsPage />))
    expect(await screen.findByText('https://wiki.example.com')).toBeInTheDocument()
    expect(GET).toHaveBeenCalledWith('/api/v1/admin/instance')
    expect(screen.getByRole('heading', { level: 1, name: 'Settings' })).toBeInTheDocument()
    expect(fact('Address (PUBLIC_URL)')).toBe('https://wiki.example.com')
    expect(fact('HTTPS')).toBe('On. Sign-in cookies are secure.')
    expect(fact('Largest map upload (MAX_MAP_UPLOAD_MB)')).toBe('200 MB')
    expect(fact('Stay signed in without visiting (SESSION_TTL_DAYS)')).toBe('30 days')
    expect(fact('Trusted proxies (TRUSTED_PROXIES)')).toBe('1 address or network')
    expect(fact('Update checks (UPDATE_CHECK)')).toBe(
      'Manual. Loreforge asks GitHub only when a DM chooses Check for updates.',
    )
    expect(fact('Maps and tiles')).toBe('3 GB')
    expect(fact('Total')).toBe('3 GB')
    expect(fact('Active players')).toBe('4')
    for (const section of ['Server', 'Limits', 'Disk use', 'Contents']) {
      expect(screen.getByRole('heading', { level: 2, name: section })).toBeInTheDocument()
    }
  })

  it('warns when the wiki is not served over HTTPS', async () => {
    GET.mockResolvedValue({
      data: { ...instance, tls: false, trustedProxies: 0 },
      response: { ok: true, status: 200 } as Response,
    })
    render(wrap(<SettingsPage />))
    expect(
      await screen.findByText('Off. Serve the wiki over HTTPS before players use it over the internet.'),
    ).toBeInTheDocument()
    expect(fact('Trusted proxies (TRUSTED_PROXIES)')).toBe('None')
  })

  it.each([
    ['off', 'Off. Loreforge never contacts GitHub.'],
    [
      'daily',
      'Daily. Loreforge also asks GitHub once a day by itself and shows DMs when a new release is out.',
    ],
  ] as const)('explains UPDATE_CHECK=%s', async (updateCheck, text) => {
    GET.mockResolvedValue({
      data: { ...instance, updateCheck },
      response: { ok: true, status: 200 } as Response,
    })
    render(wrap(<SettingsPage />))
    await screen.findByText('https://wiki.example.com')
    expect(fact('Update checks (UPDATE_CHECK)')).toBe(text)
  })

  it('says what went wrong when the facts cannot be loaded', async () => {
    GET.mockResolvedValue({
      error: { error: { code: 'forbidden', message: 'forbidden' } },
      response: { ok: false, status: 403, statusText: 'forbidden' } as Response,
    })
    render(wrap(<SettingsPage />))
    expect(await screen.findByRole('alert')).toBeInTheDocument()
  })
})

describe('the backup page', () => {
  it('offers the backup and the export as plain downloads', () => {
    render(<BackupPage />)
    const backup = screen.getByRole('link', { name: 'Download backup' })
    expect(backup).toHaveAttribute('href', '/api/v1/admin/backup')
    expect(backup).toHaveAttribute('download')
    const exported = screen.getByRole('link', { name: 'Download export' })
    expect(exported).toHaveAttribute('href', '/api/v1/admin/export')
    expect(exported).toHaveAttribute('download')
    const restore = screen.getByRole('heading', { level: 2, name: 'Restore' }).closest('section')!
    expect(within(restore).getByText('loreforge restore <backup file>')).toBeInTheDocument()
  })
})

describe('byte sizes', () => {
  it('use the largest fitting unit in the interface language', () => {
    expect(formatBytes(512, 'en')).toBe('512 byte')
    expect(formatBytes(1536, 'en')).toBe('1.5 kB')
    expect(formatBytes(5 * 1024 * 1024, 'en')).toBe('5 MB')
    // German puts a no-break space between number and unit.
    expect(formatBytes(1.25 * 1024 ** 3, 'de')).toBe('1,3\u00a0GB')
  })
})
