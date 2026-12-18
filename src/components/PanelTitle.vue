<script setup lang="ts">
defineProps<{
  as?: 'h1' | 'h2'
  secondary?: boolean
}>()
</script>

<template>
  <component :is="as ?? 'h2'" class="panel-title" :class="{ 'panel-title--secondary': secondary }">
    <slot />
  </component>
</template>

<style scoped>
.panel-title {
  min-width: 0;
  margin: 0;
  font-size: 24px;
  font-weight: 600;
  line-height: 1.3;
  letter-spacing: -0.01em;
  overflow-wrap: anywhere;
}

.panel-title--secondary {
  font-size: 20px;
}

@media (max-width: 899px) {
  .panel-title { font-size: 20px; }
  .panel-title--secondary { font-size: 18px; }
}
</style>
