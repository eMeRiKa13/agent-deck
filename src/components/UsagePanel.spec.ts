import { mount } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import UsagePanel from '@/components/UsagePanel.vue'
import { DemoProviderAdapter } from '@/data/demo'
import { i18n, setAppLocale } from '@/i18n'
import { formatResetCountdown } from '@/i18n/format'

const wrappers: Array<{ unmount(): void }> = []
afterEach(() => { wrappers.splice(0).forEach((wrapper) => wrapper.unmount()); vi.useRealTimers() })

async function mountUsage(locale: 'fr' | 'en' = 'fr') {
  setAppLocale(locale, false)
  const snapshot = await new DemoProviderAdapter().getSnapshot()
  const wrapper = mount(UsagePanel, { props: { quotas: snapshot.quotas, providers: snapshot.providers }, global: { plugins: [i18n] } })
  wrappers.push(wrapper)
  return wrapper
}

describe('usage priorities and countdowns', () => {
  it.each(['fr', 'en'] as const)('shows only the usage title in the %s heading', async (locale) => {
    const wrapper = await mountUsage(locale)
    const heading = wrapper.get('.panel-heading')
    expect(heading.get('h2').text()).toBe(locale === 'fr' ? 'Utilisation' : 'Usage')
    expect(heading.get('.panel-heading__caption').text()).toBe(locale === 'fr' ? 'Quota utilisé' : 'Quota used')
  })

  it('keeps Fable visible, promotes the weekly limit and opens read-only details', async () => {
    const wrapper = await mountUsage()
    const codex = wrapper.get('[data-provider="codex"]')
    expect(codex.get('.quota-card__windows').text()).toContain('Semaine')
    expect(codex.get('.quota-card__windows').text()).toContain('Dans')
    expect(codex.get('.quota-card__percent').text()).toContain('39')
    expect(codex.get('.quota-card__plan').text()).toContain('partagé avec ChatGPT')
    expect(wrapper.find('dialog').exists()).toBe(false)
    await codex.get('button').trigger('click')
    expect(wrapper.get('dialog').text()).toContain('Instant')
    expect(wrapper.get('.quota-details__cost').text()).toContain('crédits')
    await wrapper.get('dialog').trigger('close')
    expect(wrapper.find('dialog').exists()).toBe(false)
    const claude = wrapper.get('[data-provider="claude"]')
    expect(claude.get('.quota-card__plan').text()).toBe('Ultra')
    expect(claude.findAll('.quota-window')).toHaveLength(3)
    expect(claude.get('.quota-card__windows').text()).toContain('Fable')
    expect(claude.get('.quota-card__percent').text()).toContain('46')
    expect(claude.findAll('.quota-window__reset')).toHaveLength(2)
    const cursor = wrapper.get('[data-provider="cursor"]')
    expect(cursor.get('.quota-card__windows').text()).toContain('Modèles Grok Build')
    expect(cursor.get('.quota-card__windows').text()).toContain('Autres modèles')
    expect(cursor.get('.quota-card__windows').classes()).toContain('quota-card__windows--split')
    expect(wrapper.findAll('[aria-haspopup="dialog"]')).toHaveLength(3)
  })

  it('distinguishes missing providers from zero and groups offers by exact expiry', async () => {
    const wrapper = await mountUsage()
    const [codex, claude] = wrapper.props('quotas')
    const offer = { count: 1, expiresAtMs: Date.now() + 86_400_000 }
    await wrapper.setProps({ quotas: [
      { ...codex!, plan: 'Prolite', windows: [{ ...codex!.windows[0]!, usedPercent: 0 }] },
      { ...claude!, resetOffers: [offer, offer, offer], windows: claude!.windows.slice(1) },
    ] })
    expect(wrapper.get('[data-provider="codex"] .quota-card__plan').text()).toMatch(/^Pro ·/)
    expect(wrapper.get('[data-provider="codex"] [role="progressbar"]').attributes('aria-valuenow')).toBe('0')
    const cursor = wrapper.get('[data-provider="cursor"]')
    expect(cursor.text()).toContain('Quota indisponible')
    expect(cursor.find('[role="progressbar"]').exists()).toBe(false)
    const card = wrapper.get('[data-provider="claude"]')
    expect(card.findAll('[role="progressbar"]')).toHaveLength(2)
    expect(card.text()).toContain('3 réinitialisations offertes')
    await card.get('button').trigger('click')
    expect(wrapper.findAll('.quota-details__offers li')).toHaveLength(1)
  })

  it('updates countdowns and removes expired offers even without a provider poll', async () => {
    vi.useFakeTimers()
    vi.setSystemTime(new Date('2030-01-01T12:00:00Z'))
    const wrapper = await mountUsage()
    const quotas = wrapper.props('quotas').map((quota) => ({ ...quota, resetOffers: [{ count: 1, expiresAtMs: Date.now() + 30_000 }] }))
    await wrapper.setProps({ quotas })
    expect(wrapper.findAll('.quota-reset-offer')).toHaveLength(3)
    expect(wrapper.get('[data-provider="claude"]').text()).toContain('48 min')
    await vi.advanceTimersByTimeAsync(60_000)
    expect(wrapper.findAll('.quota-reset-offer')).toHaveLength(0)
    expect(wrapper.get('[data-provider="claude"]').text()).toContain('47 min')
  })

  it('renders English usage and never invents offers when none are reported', async () => {
    const wrapper = await mountUsage('en')
    expect(wrapper.get('.panel-heading__caption').text()).toBe('Quota used')
    expect(wrapper.get('[data-provider="codex"] .quota-card__plan').text()).toContain('shared with ChatGPT')
    expect(wrapper.get('.quota-reset-offer').text()).toContain('free reset')
    await wrapper.setProps({ quotas: wrapper.props('quotas').map((quota) => ({ ...quota, resetOffers: undefined })) })
    expect(wrapper.find('.quota-reset-offer').exists()).toBe(false)
    expect(formatResetCountdown(1000, 2000, i18n.global.t)).toBe('awaiting reset')
    expect(formatResetCountdown(2000 + (5 * 24 + 19) * 3_600_000, 2000, i18n.global.t)).toBe('In 5d 19h')
  })
})
