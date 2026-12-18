<script setup lang="ts">
import { XIcon } from '@lucide/vue'
import { useTemplateRef } from 'vue'

defineProps<{ label: string }>()

const button = useTemplateRef<HTMLButtonElement>('button')
defineExpose({ focus: () => button.value?.focus() })
</script>

<template>
  <button ref="button" type="button" class="panel-close" :aria-label="label">
    <XIcon :size="22" aria-hidden="true" />
  </button>
</template>

<style scoped>
.panel-close {
  display: grid;
  flex: none;
  width: 44px;
  height: 44px;
  place-items: center;
  border: 1px solid var(--border);
  border-radius: 14px;
  background: var(--surface-subtle);
  color: var(--muted-foreground);
}

.panel-close:hover {
  border-color: var(--border-strong);
  background: var(--hover);
  color: var(--foreground);
}
</style>
