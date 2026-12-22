<script setup lang="ts">
import { ChevronRightIcon, GiftIcon, InfoIcon } from '@lucide/vue'
import { computed, ref, watch } from 'vue'
import { useNow } from '@vueuse/core'
import { useI18n } from 'vue-i18n'
import PanelHeading from '@/components/PanelHeading.vue'
import ProviderMark from '@/components/ProviderMark.vue'
import QuotaDetails from '@/components/QuotaDetails.vue'
import QuotaWindowMeter from '@/components/QuotaWindowMeter.vue'
import type { ProviderDefinition, ProviderId, ProviderQuota } from '@/domain/dashboard'
import { activeOffers, planLabel, visibleWindows, type QuotaUpdate } from '@/domain/usage'
import type { SupportedLocale } from '@/i18n'
import { formatOfferExpiry, formatRelativeTime, localeTag } from '@/i18n/format'

const props = defineProps<{
  quotas: ProviderQuota[]
  providers: ProviderDefinition[]
  updates?: Partial<Record<ProviderId, QuotaUpdate>>
}>()
const { t, locale } = useI18n({ useScope: 'global' })
const currentLocale = computed(() => locale.value as SupportedLocale)
const now = useNow({ interval: 30_000 })
const selectedId = ref<ProviderId>()
const percent = computed(() => new Intl.NumberFormat(localeTag(currentLocale.value), { style: 'percent' }))

// Keep provider order stable even if a refresh returns only a subset of quotas.
const cards = computed(() => props.providers.map(({ id, name }) => {
  const quota = props.quotas.find((item) => item.provider === id)
  const windows = quota ? visibleWindows(quota) : []
  const offers = activeOffers(quota?.resetOffers, now.value.getTime())
  const expiry = offers[0]?.expiresAtMs
  const date = expiry && formatOfferExpiry(expiry, now.value.getTime(), currentLocale.value, t)
  const update = windows.length ? props.updates?.[id] : undefined
  // A scoped weekly limit supplements the headline total; never add percentages.
  const headline = windows.length === 1 ? windows[0]
    : windows.find((window) => window.id === 'claude-week')
  return {
    id, name, quota, windows, headline, update, offers,
    staleTime: update?.stale ? formatRelativeTime(update.at, currentLocale.value, t) : null,
    offerCount: offers.reduce((count, offer) => count + offer.count, 0),
    offerExpiry: date && offers.length > 1 ? t('usage.nextExpiry', { date }) : date,
    soon: expiry && expiry - now.value.getTime() < 86_400_000,
  }
}))
const selected = computed(() => cards.value.find((card) => card.id === selectedId.value))
watch(selected, (card) => {
  if (!card?.windows.length) selectedId.value = undefined
})
const lastUpdate = computed(() => {
  const times = cards.value.flatMap((card) => card.update ? [card.update.at] : [])
  if (!times.length) return null
  return new Intl.DateTimeFormat(localeTag(currentLocale.value), { dateStyle: 'full' }).format(Math.max(...times))
})
</script>

<template>
  <aside class="usage-panel" :aria-label="t('usage.aria')">
    <PanelHeading :title="t('usage.title')" :caption="t('usage.percentUsed')" />
    <div class="quota-list">
      <article v-for="card in cards" :key="card.id" class="quota-card" :data-provider="card.id">
        <header class="quota-card__header">
          <ProviderMark :provider="card.id" class="quota-card__mark" />
          <div class="quota-card__identity">
            <strong>{{ card.name }}</strong>
            <span v-if="card.staleTime" class="quota-stale">{{ t('usage.stale', { time: card.staleTime }) }}</span>
            <span v-else-if="card.quota && !card.windows.length" class="quota-card__local-plan">
              {{ t('usage.localPlan', { plan: planLabel(card.quota) }) }}
            </span>
            <span v-else-if="card.quota" class="quota-card__plan">
              {{ planLabel(card.quota) }}<template v-if="card.id === 'codex'"> · {{ t('usage.shared') }}</template>
            </span>
          </div>
          <strong v-if="card.headline" class="quota-card__percent">
            {{ percent.format(card.headline.usedPercent / 100) }}
          </strong>
          <button v-if="card.windows.length" type="button" class="quota-card__open" aria-haspopup="dialog"
            :aria-label="t('usage.details', { provider: card.name })" @click="selectedId = card.id">
            <ChevronRightIcon :size="24" aria-hidden="true" />
          </button>
          <span v-else class="quota-card__missing">{{ t('usage.unavailable') }}<InfoIcon :size="22" aria-hidden="true" /></span>
        </header>
        <div v-if="card.windows.length" class="quota-card__windows" :class="{
          'quota-card__windows--single': card.windows.length === 1,
          'quota-card__windows--split': card.windows.length > 1 && (!card.headline || card.windows.length > 2),
        }">
          <QuotaWindowMeter v-for="window in card.windows" :key="window.id"
            :window :provider="card.name" :now-ms="now.getTime()" :promoted="window === card.headline"
            :same-reset="window !== card.headline && !!window.resetAtMs && window.resetAtMs === card.headline?.resetAtMs" />
        </div>
        <div v-if="card.offerCount" class="quota-reset-offer" :class="{ 'is-soon': card.soon }">
          <GiftIcon :size="19" aria-hidden="true" />
          <span>{{ t('usage.resetOffers', { count: card.offerCount }, card.offerCount) }}<template v-if="card.offerExpiry"> · {{ card.offerExpiry }}</template></span>
        </div>
      </article>
    </div>
    <footer v-if="lastUpdate" class="usage-panel__date">{{ t('usage.measured', { date: lastUpdate }) }}</footer>
    <QuotaDetails v-if="selected?.quota && selected.windows.length" :quota="selected.quota" :name="selected.name"
      :offers="selected.offers" :now-ms="now.getTime()" :update="selected.update" @close="selectedId = undefined" />
  </aside>
</template>
