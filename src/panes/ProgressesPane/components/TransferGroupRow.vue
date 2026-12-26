<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import JmIcon from '../../../components/JmIcon.vue'
import type { TransferGroup } from '../../../utils/transferGroups.ts'

const GROUP_PAGE_STEP = 50
const props = defineProps<{ group: TransferGroup; onlyFailed?: boolean; completedTab?: boolean }>()
const expanded = ref(false)
const failures = ref(false)
const visibleLimit = ref(GROUP_PAGE_STEP)
const failedOnly = computed(() => props.onlyFailed || failures.value)
const entries = computed(() =>
  failedOnly.value ? props.group.entries.filter(([, task]) => task.state === 'Failed') : props.group.entries,
)
const visibleEntries = computed(() => entries.value.slice(0, visibleLimit.value))
const open = computed(() => expanded.value || props.onlyFailed)
watch(
  () => props.group.failed,
  (count) => {
    if (!count) failures.value = false
  },
)
watch(open, (isOpen) => {
  if (!isOpen) visibleLimit.value = GROUP_PAGE_STEP
})

function toggle() {
  if (props.onlyFailed) return
  if (failures.value) expanded.value = true
  else expanded.value = !expanded.value
  failures.value = false
}

function showFailures() {
  failures.value = true
  expanded.value = true
}
</script>

<template>
  <section class="transfer-group">
    <div class="group-heading">
      <button type="button" class="group-toggle" :aria-expanded="!!open" :disabled="onlyFailed" @click="toggle">
        <JmIcon name="chevron-right" :size="15" class="group-chevron" :class="{ 'is-open': !!open }" />
        <span class="group-copy">
          <strong>{{ group.title }}</strong>
          <small>{{ completedTab ? `${group.completed} 话` : `${group.completed} / ${group.total} 话` }}</small>
        </span>
      </button>
      <button
        v-if="!completedTab && group.failed"
        type="button"
        class="group-failures"
        :aria-label="`查看《${group.title}》失败的 ${group.failed} 话`"
        @click="showFailures">
        {{ group.failed }} 失败
      </button>
    </div>
    <div v-if="open" class="group-chapters">
      <slot :entries="visibleEntries" />
      <button
        v-if="entries.length > visibleEntries.length"
        type="button"
        class="group-more"
        @click="visibleLimit += GROUP_PAGE_STEP">
        展开剩余 {{ entries.length - visibleEntries.length }} 话
      </button>
    </div>
  </section>
</template>

<style scoped>
.transfer-group {
  min-width: 0;
  border-radius: var(--jm-r-md);
  background: var(--jm-surface);
  border: 1px solid var(--jm-line);
}
.group-heading {
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 0 12px;
}
.group-toggle,
.group-failures {
  border: 0;
  background: transparent;
  color: inherit;
  font: inherit;
  cursor: pointer;
}
.group-toggle {
  flex: 1;
  min-width: 0;
  display: flex;
  align-items: center;
  gap: 8px;
  min-height: 50px;
  padding: 6px 0;
  text-align: left;
}
.group-toggle:disabled {
  opacity: 1;
  cursor: default;
}
.group-chevron {
  flex: 0 0 auto;
  color: var(--jm-text-3);
  transition: transform var(--jm-dur-fast) var(--jm-ease-out);
}
.group-chevron.is-open {
  transform: rotate(90deg);
}
.group-copy {
  min-width: 0;
  display: grid;
  gap: 3px;
}
.group-copy strong {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: var(--jm-fs-sm);
  font-weight: 600;
}
.group-copy small {
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  font-variant-numeric: tabular-nums;
}
.group-failures {
  padding: 4px 8px;
  color: var(--jm-danger);
  border-radius: var(--jm-r-pill);
  background: var(--jm-danger-soft);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  transition: transform var(--jm-dur-fast) var(--jm-ease-out);
}
.group-failures:active {
  transform: scale(0.95);
}
.group-chapters {
  display: grid;
  gap: 6px;
  padding: 0 8px 8px;
  animation: group-expand-in 160ms var(--jm-ease-out);
}
@keyframes group-expand-in {
  from {
    opacity: 0;
    transform: translateY(-4px);
  }
}
.group-more {
  min-height: 36px;
  border: 1px dashed var(--jm-line-strong);
  border-radius: var(--jm-r-sm);
  background: var(--jm-bg);
  color: var(--jm-text-2);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  font-variant-numeric: tabular-nums;
  cursor: pointer;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}
.group-more:active {
  transform: scale(0.98);
  background: var(--jm-sunken);
}
</style>
