<script setup lang="ts">
import { computed } from 'vue'
import claudeLogo from '@/assets/ai-logos/claude.svg'
import codexLogo from '@/assets/ai-logos/codex.svg'
import grokBuildLogo from '@/assets/ai-logos/grok-build.png'
import { providerNames, type ProviderId } from '@/domain/dashboard'

const { provider, size = 'md' } = defineProps<{
  provider: ProviderId
  size?: 'xs' | 'sm' | 'md' | 'lg'
}>()

const logos: Record<ProviderId, string> = {
  codex: codexLogo,
  claude: claudeLogo,
  cursor: grokBuildLogo,
}

const sizes = {
  xs: 'size-5 rounded-full',
  sm: 'size-8 rounded-full',
  md: 'size-10 rounded-full',
  lg: 'size-12 rounded-full',
}

const classes = computed(() => [`provider-mark--${provider}`, sizes[size]])
</script>

<template>
  <span class="provider-mark" :class="classes" role="img" :aria-label="providerNames[provider]">
    <img :src="logos[provider]" alt="" draggable="false" />
  </span>
</template>
