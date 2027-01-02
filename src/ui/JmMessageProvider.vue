<script setup lang="ts">
import { onBeforeUnmount, provide, reactive, ref } from 'vue'
import JmIcon from '../components/JmIcon.vue'
import { RenderVNode } from './RenderVNode.ts'
import {
  JM_MESSAGE_KEY,
  type MessageApi,
  type MessageContent,
  type MessageOptions,
  type MessageReactive,
  type MessageType,
} from './types.ts'

interface InternalToastItem {
  id: number
  type: MessageType
  content: MessageContent
  closable: boolean
}

const MAX_VISIBLE_TOASTS = 5
const items = ref<InternalToastItem[]>([])
const timers = new Map<number, ReturnType<typeof setTimeout>>()
let nextToastId = 1

function clearToastTimer(id: number) {
  const timer = timers.get(id)
  if (timer !== undefined) {
    clearTimeout(timer)
    timers.delete(id)
  }
}

function removeToast(id: number) {
  clearToastTimer(id)
  const index = items.value.findIndex((item) => item.id === id)
  if (index !== -1) {
    items.value.splice(index, 1)
  }
}

function defaultDuration(type: MessageType): number {
  if (type === 'loading') return 0
  if (type === 'error' || type === 'warning') return 3800
  return 2800
}

function createToast(type: MessageType, content: MessageContent, options?: MessageOptions): MessageReactive {
  const id = nextToastId++
  const item = reactive<InternalToastItem>({
    id,
    type,
    content,
    closable: Boolean(options?.closable),
  })

  if (items.value.length >= MAX_VISIBLE_TOASTS) {
    const victim = items.value.find((candidate) => candidate.type !== 'loading') ?? items.value[0]
    if (victim) removeToast(victim.id)
  }
  items.value.push(item)

  const duration = options?.duration ?? defaultDuration(type)
  if (duration > 0) {
    timers.set(
      id,
      setTimeout(() => {
        timers.delete(id)
        removeToast(id)
      }, duration),
    )
  }

  return {
    get content() {
      return item.content
    },
    set content(next: MessageContent) {
      item.content = next
    },
    get type() {
      return item.type
    },
    set type(next: MessageType) {
      item.type = next
    },
    destroy() {
      removeToast(id)
    },
  }
}

const api: MessageApi = {
  create: (content, options) => createToast(options?.type ?? 'info', content, options),
  info: (content, options) => createToast('info', content, options),
  success: (content, options) => createToast('success', content, options),
  warning: (content, options) => createToast('warning', content, options),
  error: (content, options) => createToast('error', content, options),
  loading: (content, options) => createToast('loading', content, options),
  destroyAll() {
    for (const timer of timers.values()) clearTimeout(timer)
    timers.clear()
    items.value = []
  },
}

provide(JM_MESSAGE_KEY, api)

onBeforeUnmount(() => {
  api.destroyAll()
})
</script>

<template>
  <slot />
  <Teleport to="body">
    <div class="jm-ui-toast-host" aria-live="polite" aria-atomic="false">
      <TransitionGroup name="jm-toast">
        <div
          v-for="item in items"
          :key="item.id"
          class="jm-ui-toast"
          :class="`jm-ui-toast--${item.type}`"
          role="status">
          <span class="jm-ui-toast__icon" aria-hidden="true">
            <svg
              v-if="item.type === 'loading'"
              class="jm-ui-spin__svg"
              width="16"
              height="16"
              viewBox="0 0 24 24"
              fill="none">
              <circle cx="12" cy="12" r="9" stroke="currentColor" stroke-opacity="0.22" stroke-width="2.4" />
              <path d="M12 3a9 9 0 0 1 9 9" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" />
            </svg>
            <JmIcon v-else-if="item.type === 'success'" name="circle-check" :size="17" variant="duotone" />
            <JmIcon v-else name="alert-circle" :size="17" variant="duotone" />
          </span>
          <span class="jm-ui-toast__content">
            <RenderVNode :content="item.content" />
          </span>
          <button
            v-if="item.closable"
            type="button"
            class="jm-ui-toast__close"
            aria-label="关闭提示"
            @click="removeToast(item.id)">
            <JmIcon name="close" :size="13" />
          </button>
        </div>
      </TransitionGroup>
    </div>
  </Teleport>
</template>
