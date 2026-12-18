<script setup lang="ts">
import PanelTitle from '@/components/PanelTitle.vue'

defineProps<{
  title: string
  count?: number | string
  caption?: string
  secondary?: boolean
}>()
</script>

<template>
  <header class="panel-heading">
    <PanelTitle class="panel-heading__title" :secondary>{{ title }}</PanelTitle>
    <span v-if="caption" class="panel-heading__caption">{{ caption }}</span>
    <span v-if="count !== undefined" class="panel-heading__count">{{ count }}</span>
  </header>
</template>

<style scoped>
.panel-heading {
  display: flex;
  flex: none;
  align-items: center;
  flex-wrap: wrap;
  gap: 6px 12px;
}

.panel-heading__title {
  flex: 1 1 auto;
}

.panel-heading__caption,
.panel-heading__count {
  color: var(--muted-foreground);
  font-size: 16px;
  line-height: 1.35;
}

.panel-heading__count {
  min-width: 32px;
  padding: 4px 10px;
  background: var(--surface-subtle);
  border-radius: 999px;
  text-align: center;
  font-size: 14px;
  font-weight: 600;
  font-variant-numeric: tabular-nums;
}

@media (max-width: 899px) {
  .panel-heading__caption,
  .panel-heading__count { font-size: 13px; }
}
</style>
