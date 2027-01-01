<script setup lang="ts">
import { computed } from 'vue'

const props = withDefaults(defineProps<{ name: string; size?: number }>(), { size: 20 })

const icons = import.meta.glob('../assets/icons/*.svg', {
  eager: true,
  query: '?raw',
  import: 'default',
}) as Record<string, string>

const svg = computed(() => {
  const hit = Object.entries(icons).find(([path]) => path.endsWith(`/${props.name}.svg`))
  return hit ? hit[1] : ''
})
</script>

<template>
  <span class="icon" :style="{ width: size + 'px', height: size + 'px' }" v-html="svg" />
</template>

<style scoped>
.icon {
  display: inline-flex;
  flex: none;
}
.icon :deep(svg) {
  width: 100%;
  height: 100%;
  display: block;
  color: inherit;
}
</style>
