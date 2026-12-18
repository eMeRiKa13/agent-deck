<script setup lang="ts">
import { ClockIcon } from '@lucide/vue'
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import type { QuotaWindow } from '@/domain/dashboard'
import { quotaLabel } from '@/domain/usage'
import type { SupportedLocale } from '@/i18n'
import { formatResetCountdown, formatResetTime, localeTag, translateUiText } from '@/i18n/format'

const props = defineProps<{
  window: QuotaWindow
  provider: string
  nowMs: number
  promoted?: boolean
  sameReset?: boolean
  absolute?: boolean
}>()
const { t, locale } = useI18n({ useScope: 'global' })
const currentLocale = computed(() => locale.value as SupportedLocale)
const percent = computed(() => new Intl.NumberFormat(localeTag(currentLocale.value), {
  style: 'percent', maximumFractionDigits: 0,
}).format(props.window.usedPercent / 100))
const tone = computed(() => props.window.usedPercent >= 75 ? 'danger' : props.window.usedPercent >= 60 ? 'warning' : 'default')
const label = computed(() => translateUiText(quotaLabel(props.window, props.sameReset), t))
const resetTitle = computed(() => props.window.resetAtMs
  ? formatResetTime(props.window.resetAtMs, currentLocale.value, t) : undefined)
const resetText = computed(() => props.window.resetAtMs
  ? (props.absolute ? resetTitle.value : formatResetCountdown(props.window.resetAtMs, props.nowMs, t))
  : translateUiText(props.window.resetText ?? { key: 'quota.resetUnknown' }, t))
</script>

<template>
  <div class="quota-window">
    <div class="quota-window__labels">
      <span>{{ label }}</span>
      <strong v-if="!promoted">{{ percent }}</strong>
    </div>
    <div class="quota-meter" :class="`quota-meter--${tone}`" role="progressbar"
      :aria-label="t('usage.progress', { provider, label: translateUiText(quotaLabel(window), t) })"
      aria-valuemin="0" aria-valuemax="100" :aria-valuenow="window.usedPercent">
      <span :style="{ width: `${window.usedPercent}%` }" />
    </div>
    <span v-if="!sameReset" class="quota-window__reset" :class="{ 'is-inline': promoted }" :title="resetTitle">
      <ClockIcon :size="18" aria-hidden="true" />{{ resetText }}
    </span>
  </div>
</template>
