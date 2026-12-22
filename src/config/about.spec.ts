import { invoke, isTauri } from '@tauri-apps/api/core'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import mainCapability from '../../src-tauri/capabilities/main.json'
import tauriConfig from '../../src-tauri/tauri.conf.json'
import {
  APP_VERSION,
  EXTERNAL_LINKS,
  openExternalLink,
  resolveExternalLink,
  type ExternalLinkId,
} from '@/config/about'

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))

const mockedIsTauri = vi.mocked(isTauri)
const mockedInvoke = vi.mocked(invoke)

describe('About metadata and external links', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('keeps the displayed version aligned with the Tauri bundle', () => {
    expect(APP_VERSION).toBe(tauriConfig.version)
  })

  it('delegates allow-listed links to the native desktop command', async () => {
    mockedIsTauri.mockReturnValue(true)

    for (const linkId of Object.keys(EXTERNAL_LINKS) as ExternalLinkId[]) {
      await openExternalLink(linkId, 'fr')
    }

    expect(mockedInvoke.mock.calls).toEqual([
      ['open_external_link', { linkId: 'enchanter', locale: 'fr' }],
      ['open_external_link', { linkId: 'github', locale: 'fr' }],
      ['open_external_link', { linkId: 'corsair', locale: 'fr' }],
    ])
  })

  it('resolves the localized CORSAIR page and keeps the other URLs stable', () => {
    expect(resolveExternalLink('corsair', 'en')).toBe(EXTERNAL_LINKS.corsair.en)
    expect(resolveExternalLink('corsair', 'fr')).toBe(EXTERNAL_LINKS.corsair.fr)
    expect(resolveExternalLink('enchanter', 'en')).toBe(EXTERNAL_LINKS.enchanter.en)
    expect(resolveExternalLink('enchanter', 'fr')).toBe(EXTERNAL_LINKS.enchanter.fr)
    expect(resolveExternalLink('github', 'en')).toBe(EXTERNAL_LINKS.github.en)
    expect(resolveExternalLink('github', 'fr')).toBe(EXTERNAL_LINKS.github.fr)
  })

  it('grants only the two dashboard commands and native title bar gestures to the main WebView', () => {
    expect(tauriConfig.app.windows).toHaveLength(1)
    expect(tauriConfig.app.windows[0]).toMatchObject({ label: 'main', create: false, dragDropEnabled: false })
    expect(tauriConfig.app.security.capabilities).toEqual([mainCapability.identifier])
    expect(mainCapability.webviews).toEqual(['main'])
    expect(mainCapability.local).toBe(true)
    expect(mainCapability).not.toHaveProperty('windows')
    expect(mainCapability).not.toHaveProperty('remote')
    expect(mainCapability.permissions).toEqual([
      'allow-get-dashboard-snapshot',
      'allow-open-external-link',
      'core:window:allow-start-dragging',
      'core:window:allow-internal-toggle-maximize',
    ])
  })

  it('blocks embedded pages, form submissions and remote content', () => {
    const directives = tauriConfig.app.security.csp.split('; ')
    expect(directives).toEqual(expect.arrayContaining([
      "default-src 'none'", "script-src 'self'", "base-uri 'none'", "form-action 'none'",
      "frame-src 'none'", "object-src 'none'", 'connect-src ipc: http://ipc.localhost',
    ]))
  })

  it('uses a safe browser fallback in the web preview', async () => {
    mockedIsTauri.mockReturnValue(false)
    const openWindow = vi.spyOn(window, 'open').mockImplementation(() => null)

    await openExternalLink('corsair', 'en')

    expect(openWindow).toHaveBeenCalledWith(EXTERNAL_LINKS.corsair.en, '_blank', 'noopener,noreferrer')
    expect(mockedInvoke).not.toHaveBeenCalled()
  })

  it('rejects links outside the fixed allow list', async () => {
    mockedIsTauri.mockReturnValue(true)

    await expect(openExternalLink('constructor' as ExternalLinkId, 'en')).rejects.toThrow('External link is not allowed')
    await expect(openExternalLink('github', 'de' as 'fr')).rejects.toThrow('External link is not allowed')
    await expect(openExternalLink('unknown' as ExternalLinkId, 'en')).rejects.toThrow('External link is not allowed')
    expect(mockedInvoke).not.toHaveBeenCalled()
  })
})
