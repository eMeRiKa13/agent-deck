<script setup lang="ts">
import { computed, onMounted, useTemplateRef } from 'vue'
import { useI18n } from 'vue-i18n'
import PanelCloseButton from '@/components/PanelCloseButton.vue'
import PanelTitle from '@/components/PanelTitle.vue'
import ProviderMark from '@/components/ProviderMark.vue'
import QuotaWindowMeter from '@/components/QuotaWindowMeter.vue'
import type { ProviderQuota, ResetOffer } from '@/domain/dashboard'
import { planLabel, type QuotaUpdate } from '@/domain/usage'
import type { SupportedLocale } from '@/i18n'
import { formatOfferExpiryTime, formatUsageCost, localeTag } from '@/i18n/format'

const props = defineProps<{
  name: string
  quota: ProviderQuota
  offers: ResetOffer[]
  update?: QuotaUpdate
  nowMs: number
}>()
const emit = defineEmits<{ close: [] }>()
const { t, locale } = useI18n({ useScope: 'global' })
const currentLocale = computed(() => locale.value as SupportedLocale)
const measuredAt = computed(() => props.update && new Intl.DateTimeFormat(localeTag(currentLocale.value), {
  dateStyle: 'medium', timeStyle: 'short',
}).format(props.update.at))
const dialog = useTemplateRef<HTMLDialogElement>('dialog')

// A native modal keeps the dashboard inert and restores focus on dismissal.
onMounted(() => dialog.value?.showModal())
</script>

<template>
  <dialog ref="dialog" class="quota-details" :aria-label="t('usage.details', { provider: name })"
    @click.self="dialog?.close()" @close="emit('close')">
    <div class="quota-details__panel">
      <header>
        <ProviderMark :provider="quota.provider" />
        <PanelTitle secondary>{{ name }} · {{ planLabel(quota) }}</PanelTitle>
        <PanelCloseButton :label="t('usage.close')" @click="dialog?.close()" />
      </header>
      <div class="quota-details__body">
        <p v-if="quota.provider === 'codex'">{{ t('usage.codexScope') }}</p>
        <strong>{{ t('usage.percentUsed') }}</strong>
        <QuotaWindowMeter v-for="window in quota.windows" :key="window.id"
          :window :provider="name" :now-ms absolute />
        <p v-if="quota.cost" class="quota-details__cost">{{ formatUsageCost(quota.cost, currentLocale, t) }}</p>
        <ul v-if="offers.length" class="quota-details__offers">
          <li v-for="offer in offers" :key="offer.expiresAtMs ?? 'unknown'">
            {{ t('usage.resetOffers', { count: offer.count }, offer.count) }} ·
            {{ offer.expiresAtMs ? formatOfferExpiryTime(offer.expiresAtMs, currentLocale, t) : t('usage.expiryUnknown') }}
          </li>
        </ul>
        <p v-if="measuredAt" :class="{ 'quota-stale': update?.stale }">{{ t('usage.measured', { date: measuredAt }) }}</p>
      </div>
    </div>
  </dialog>
</template>
