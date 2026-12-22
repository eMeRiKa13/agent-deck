import { computed, onMounted, onScopeDispose, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useEventListener, useTimeoutPoll } from '@vueuse/core'
import { createProviderAdapter } from '@/data/tauri'
import type { QuotaUpdate } from '@/domain/usage'
import type { AgentSession, DashboardSnapshot, ProviderId, SessionStatus, UiText } from '@/domain/dashboard'
import type { SupportedLocale } from '@/i18n'
import { localeTag, translateUiText } from '@/i18n/format'

const POLLING_INTERVAL_MS = 15_000
const QUOTA_POLLING_INTERVAL_MS = 120_000

const MAX_QUOTA_AGE_MS = 10 * 60_000

export function useDashboard() {
  const adapter = createProviderAdapter()
  const { t, locale } = useI18n({ useScope: 'global' })
  const snapshot = ref<DashboardSnapshot | null>(null)
  // Session refreshes must never advance the timestamp of a cached quota.
  const quotaUpdates = ref<Partial<Record<ProviderId, QuotaUpdate>>>({})
  const activeProvider = ref<ProviderId | 'all'>('all')
  const selectedSessionId = ref('')
  const search = ref('')
  const statusFilter = ref<SessionStatus[]>([])
  const refreshing = ref(false)
  const error = ref(false)
  let pendingLoad: Promise<void> | null = null
  let pendingLoadIncludesQuotas = false
  let queuedQuotaLoad: Promise<void> | null = null
  const quotaErrors = new Map<ProviderId, UiText>()

  const sessions = computed(() => {
    const tag = localeTag(locale.value as SupportedLocale)
    const query = search.value.trim().toLocaleLowerCase(tag)
    return (snapshot.value?.sessions ?? []).filter((session) => {
      const matchesProvider = activeProvider.value === 'all' || session.provider === activeProvider.value
      const matchesStatus = statusFilter.value.length === 0 || statusFilter.value.includes(session.status)
      const matchesSearch =
        query.length === 0 ||
        `${translateUiText(session.title, t)} ${translateUiText(session.project, t)} ${translateUiText(session.summary, t)}`
          .toLocaleLowerCase(tag)
          .includes(query)
      return matchesProvider && matchesSearch && matchesStatus
    })
  })

  const selectedSession = computed<AgentSession | null>(
    () => sessions.value.find((session) => session.id === selectedSessionId.value) ?? null,
  )

  watch(
    sessions,
    (visibleSessions) => {
      const selectedIsVisible = visibleSessions.some((session) => session.id === selectedSessionId.value)
      if (!selectedIsVisible) selectedSessionId.value = visibleSessions[0]?.id ?? ''
    },
    { flush: 'sync', immediate: true },
  )

  const activeCount = computed(
    () => snapshot.value?.sessions.filter((session) => session.status === 'working').length ?? 0,
  )

  const attentionCount = computed(
    () =>
      snapshot.value?.sessions.filter((session) => session.status === 'waiting' || session.status === 'attention')
        .length ?? 0,
  )

  // Expire even if the next IPC request hangs or the display has just woken up.
  let expiryTimer: ReturnType<typeof setTimeout> | undefined
  let disposed = false
  let lastFullRefresh = 0

  function expireQuotas() {
    clearTimeout(expiryTimer)
    if (!snapshot.value || disposed) return
    const now = Date.now()
    let remaining = Infinity
    const valid = snapshot.value.quotas.filter(({ provider }) => {
      const age = now - (quotaUpdates.value[provider]?.at ?? lastFullRefresh)
      if (age >= 0 && age < MAX_QUOTA_AGE_MS) {
        remaining = Math.min(remaining, MAX_QUOTA_AGE_MS - age)
        return true
      }
      delete quotaUpdates.value[provider]
      return false
    })
    if (valid.length !== snapshot.value.quotas.length) snapshot.value.quotas = valid
    if (Number.isFinite(remaining)) expiryTimer = setTimeout(expireQuotas, remaining)
  }

  useEventListener(document, 'visibilitychange', expireQuotas)
  useEventListener(window, 'focus', expireQuotas)
  onScopeDispose(() => {
    disposed = true
    clearTimeout(expiryTimer)
  })

  function mergeQuotas(next: DashboardSnapshot): DashboardSnapshot {
    const quotas = [...next.quotas]
    const updates: Partial<Record<ProviderId, QuotaUpdate>> = {}
    lastFullRefresh = next.refreshedAtMs
    quotaErrors.clear()
    for (const provider of next.providers) {
      const id = provider.id
      const fresh = next.quotas.find((item) => item.provider === id)
      if (fresh?.windows.length) {
        updates[id] = { at: lastFullRefresh, stale: false }
        continue
      }
      if (provider.error) quotaErrors.set(id, provider.error)
      // A local plan is never a measurement. Reuse requires Rust's explicit
      // confirmation of the exact last reading for the same account.
      const previous = quotaUpdates.value[id]
      if (fresh || !previous || provider.reuseQuotaAtMs !== previous.at) continue
      const cached = snapshot.value?.quotas.find((item) => item.provider === id)
      if (cached?.windows.length) {
        quotas.push(cached)
        updates[id] = { at: previous.at, stale: true }
      }
    }
    quotaUpdates.value = updates
    return { ...next, quotas }
  }

  async function performLoad(includeQuotas: boolean) {
    error.value = false
    try {
      const next = await adapter.getSnapshot({ includeQuotas })
      if (disposed) return
      snapshot.value = includeQuotas ? mergeQuotas(next) : {
        ...next,
        providers: next.providers.map((provider) => ({
          ...provider,
          error: provider.error ?? quotaErrors.get(provider.id),
        })),
        quotas: snapshot.value?.quotas ?? [],
      }
    } catch {
      // A failed full IPC exchange cannot confirm account continuity.
      if (includeQuotas && snapshot.value) {
        snapshot.value.quotas = []
        quotaUpdates.value = {}
        quotaErrors.clear()
      }
      error.value = true
    } finally {
      expireQuotas()
    }
  }

  function startLoad(includeQuotas: boolean): Promise<void> {
    pendingLoadIncludesQuotas = includeQuotas
    const request = performLoad(includeQuotas).finally(() => {
      if (pendingLoad === request) {
        pendingLoad = null
        pendingLoadIncludesQuotas = false
      }
    })
    pendingLoad = request
    return request
  }

  // Coalesce overlapping polls and promote a queued request when fresh quotas are required.
  function load(includeQuotas: boolean): Promise<void> {
    if (!pendingLoad) return startLoad(includeQuotas)
    if (!includeQuotas || pendingLoadIncludesQuotas) return pendingLoad

    if (!queuedQuotaLoad) {
      queuedQuotaLoad = pendingLoad
        .then(() => load(true))
        .finally(() => {
          queuedQuotaLoad = null
        })
    }
    return queuedQuotaLoad
  }

  async function refresh() {
    refreshing.value = true
    try {
      await load(true)
    } finally {
      refreshing.value = false
    }
  }

  function selectProvider(provider: ProviderId | 'all') {
    activeProvider.value = provider
  }

  function selectSession(id: string) {
    selectedSessionId.value = id
  }

  const { resume: resumeSessionPolling } = useTimeoutPoll(() => load(false), POLLING_INTERVAL_MS, {
    immediate: false,
  })

  const { resume: resumeQuotaPolling } = useTimeoutPoll(() => load(true), QUOTA_POLLING_INTERVAL_MS, {
    immediate: false,
  })

  onMounted(async () => {
    await load(true)
    if (disposed) return
    resumeSessionPolling()
    resumeQuotaPolling()
  })

  return {
    snapshot,
    quotaUpdates,
    sessions,
    selectedSession,
    selectedSessionId,
    activeProvider,
    activeCount,
    attentionCount,
    search,
    statusFilter,
    refreshing,
    pollingIntervalSeconds: POLLING_INTERVAL_MS / 1_000,
    quotaPollingIntervalSeconds: QUOTA_POLLING_INTERVAL_MS / 1_000,
    error,
    refresh,
    selectProvider,
    selectSession,
  }
}
