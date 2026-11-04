<script setup lang="ts">
import { InfoIcon, LayoutGridIcon } from '@lucide/vue'
import { useI18n } from 'vue-i18n'
import AgentDeckMark from '@/components/AgentDeckMark.vue'
import ProviderMark from '@/components/ProviderMark.vue'
import type { ProviderDefinition, ProviderId } from '@/domain/dashboard'
import { translateUiText } from '@/i18n/format'

defineProps<{
  providers: ProviderDefinition[]
  activeProvider: ProviderId | 'all'
}>()

const emit = defineEmits<{
  selectProvider: [provider: ProviderId | 'all']
  openAbout: []
}>()

const { t } = useI18n({ useScope: 'global' })

function providerLabel(provider: ProviderDefinition) {
  if (provider.error) {
    return t('navigation.providerError', {
      provider: provider.name,
      error: translateUiText(provider.error, t),
    })
  }
  return provider.connected
    ? t('navigation.connected', { provider: provider.name })
    : t('navigation.disconnected', { provider: provider.name })
}
</script>

<template>
  <aside class="app-sidebar">
    <div data-tauri-drag-region class="app-sidebar__drag" />

    <div class="app-sidebar__brand" :title="t('app.name')">
      <AgentDeckMark />
      <span class="sr-only">{{ t('app.name') }}</span>
    </div>

    <nav class="app-sidebar__rail" :aria-label="t('navigation.aria')">
      <button
        type="button"
        class="rail-button"
        :class="{ 'rail-button--active': activeProvider === 'all' }"
        data-provider-filter="all"
        :aria-pressed="activeProvider === 'all'"
        :aria-label="t('navigation.allAgents')"
        :title="t('navigation.allAgents')"
        @click="emit('selectProvider', 'all')"
      >
        <span class="rail-button__disc rail-button__disc--all" aria-hidden="true">
          <LayoutGridIcon :size="16" />
        </span>
      </button>

      <button
        v-for="provider in providers"
        :key="provider.id"
        type="button"
        class="rail-button"
        :class="{ 'rail-button--active': activeProvider === provider.id }"
        :data-provider-filter="provider.id"
        :aria-pressed="activeProvider === provider.id"
        :aria-label="providerLabel(provider)"
        :title="providerLabel(provider)"
        @click="emit('selectProvider', provider.id)"
      >
        <span class="rail-button__disc" aria-hidden="true">
          <ProviderMark :provider="provider.id" class="rail-button__mark" />
        </span>
        <span
          class="rail-button__status"
          :class="{
            'rail-button__status--online': provider.connected && !provider.error,
            'rail-button__status--warning': Boolean(provider.error),
          }"
          aria-hidden="true"
        />
      </button>
    </nav>

    <button
      type="button"
      class="rail-button rail-button--about"
      data-about-trigger
      :aria-label="t('navigation.aboutLocal')"
      :title="t('navigation.aboutLocal')"
      @click="emit('openAbout')"
    >
      <InfoIcon :size="18" aria-hidden="true" />
    </button>
  </aside>
</template>
