import type { ProviderQuota, QuotaWindow, ResetOffer } from './dashboard'

export type QuotaUpdate = { at: number; stale: boolean }

// Current clients may still return legacy plan identifiers.
export function planLabel({ provider, plan }: ProviderQuota) {
  if (provider === 'codex' && plan.toLowerCase() === 'prolite') return 'Pro'
  if (provider === 'claude' && plan === 'Max 20×') return 'Ultra'
  if (provider === 'cursor' && plan.toLowerCase() === 'pro_plus') return 'Pro+'
  return plan
}

export function quotaLabel(window: QuotaWindow, compact = false) {
  if (window.id === 'cursor-auto') return { key: 'quota.cursorModels' }
  if (window.id === 'cursor-api') return { key: 'quota.otherModels' }
  const label = window.label
  if (compact && typeof label !== 'string' && label.key === 'quota.modelWeekly' && label.params?.model) {
    return String(label.params.model)
  }
  return label
}

export function visibleWindows(quota: ProviderQuota) {
  const { provider, windows } = quota
  if (provider === 'cursor') {
    const models = windows.filter(({ id }) => id === 'cursor-auto' || id === 'cursor-api')
    if (models.length) return models
  }
  if (provider === 'claude') {
    const regular = ['claude-week', 'claude-session'].flatMap((key) => windows.filter(({ id }) => id === key))
    // Keep Fable visible even when the general limit is far from exhausted.
    const fable = windows.filter(({ label }) => typeof label !== 'string'
      && label.key === 'quota.modelWeekly' && /^fable\b/i.test(String(label.params?.model)))
    if (regular.length) return [...regular, ...fable]
  }
  return windows
}

// Only combine grants expiring at exactly the same instant.
export function activeOffers(offers: ResetOffer[] = [], now: number) {
  const grouped = new Map<number | undefined, number>()
  for (const { count, expiresAtMs } of offers) {
    const expiry = expiresAtMs ?? undefined
    if (count <= 0 || (expiry !== undefined && expiry <= now)) continue
    grouped.set(expiry, (grouped.get(expiry) ?? 0) + count)
  }
  return Array.from(grouped, ([expiresAtMs, count]) => ({ expiresAtMs, count }))
    .sort((a, b) => (a.expiresAtMs ?? Infinity) - (b.expiresAtMs ?? Infinity))
}
