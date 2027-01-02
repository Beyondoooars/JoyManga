<script setup lang="ts">
import { nextTick, onBeforeUnmount, provide, reactive, ref } from 'vue'
import JmIcon from '../components/JmIcon.vue'
import { registerBackHandler } from '../composables/useAndroidBack.ts'
import JmButton from './JmButton.vue'
import { RenderVNode } from './RenderVNode.ts'
import {
  JM_DIALOG_KEY,
  type ButtonType,
  type DialogApi,
  type DialogOptions,
  type DialogReactive,
  type DialogType,
} from './types.ts'

interface ManagedDialogRecord {
  id: number
  visible: boolean
  loading: boolean
  confirming: boolean
  options: DialogOptions
  unregisterBack?: () => void
}

const dialogs = ref<ManagedDialogRecord[]>([])
let nextDialogId = 1

function defaultPositiveType(type: DialogType | undefined): ButtonType {
  if (type === 'info' || type === 'success') return 'info'
  return 'primary'
}

function closeRecord(record: ManagedDialogRecord) {
  if (!record.visible) return
  record.visible = false
  record.unregisterBack?.()
  record.unregisterBack = undefined
}

function finalizeLeave(record: ManagedDialogRecord) {
  const index = dialogs.value.findIndex((item) => item.id === record.id)
  if (index !== -1) {
    dialogs.value.splice(index, 1)
  }
  record.options.onAfterLeave?.()
}

function openDialog(options: DialogOptions): DialogReactive {
  const id = nextDialogId++
  const record = reactive<ManagedDialogRecord>({
    id,
    visible: true,
    loading: false,
    confirming: false,
    options,
    unregisterBack: undefined,
  })

  if (options.closeOnEsc !== false) {
    // 优先级 95：低于 useDialogBack (100)，确保经 useDialogBack 打开时由其统一接管；直接调用 useDialog 时自动支持返回键与 Esc。
    record.unregisterBack = registerBackHandler(() => {
      if (!record.visible) return false
      if (record.confirming || record.loading) return true
      if (record.options.onEsc?.() === false) return true
      if (record.options.onClose?.() === false) return true
      closeRecord(record)
      return true
    }, 95)
  }

  dialogs.value.push(record)

  void nextTick(() => {
    const card = typeof document !== 'undefined' ? document.getElementById(`jm-dialog-card-${id}`) : null
    card?.focus({ preventScroll: true })
  })

  const handle: DialogReactive = {
    get loading() {
      return record.loading
    },
    set loading(val: boolean | undefined) {
      record.loading = Boolean(val)
    },
    destroy() {
      closeRecord(record)
    },
  }
  return handle
}

async function handlePositive(record: ManagedDialogRecord, event: MouseEvent) {
  if (!record.visible || record.confirming || record.loading) return
  const cb = record.options.onPositiveClick
  if (!cb) {
    closeRecord(record)
    return
  }
  record.confirming = true
  const prevLoading = record.loading
  record.loading = true
  try {
    const accepted = await cb(event)
    if (accepted === false) return
    closeRecord(record)
  } finally {
    record.confirming = false
    if (record.visible && !prevLoading) {
      record.loading = false
    }
  }
}

function handleNegative(record: ManagedDialogRecord, event: MouseEvent) {
  if (!record.visible || record.confirming || record.loading) return
  if (record.options.onNegativeClick?.(event) === false) return
  closeRecord(record)
}

function handleCloseButton(record: ManagedDialogRecord) {
  if (!record.visible || record.confirming || record.loading) return
  if (record.options.onClose?.() === false) return
  closeRecord(record)
}

function handleBackdropClick(record: ManagedDialogRecord, event: MouseEvent) {
  if (event.target !== event.currentTarget) return
  if (!record.visible || record.confirming || record.loading) return
  const cbResult = record.options.onMaskClick?.(event)
  if (record.options.maskClosable === false) return
  if (cbResult === false) return
  closeRecord(record)
}

const api: DialogApi = {
  create: (options) => openDialog(options),
  info: (options) => openDialog({ ...options, type: options.type ?? 'info' }),
  success: (options) => openDialog({ ...options, type: options.type ?? 'success' }),
  warning: (options) => openDialog({ ...options, type: options.type ?? 'warning' }),
  error: (options) => openDialog({ ...options, type: options.type ?? 'error' }),
  destroyAll() {
    for (const record of dialogs.value) {
      record.unregisterBack?.()
      record.unregisterBack = undefined
      record.visible = false
    }
    dialogs.value = []
  },
}

provide(JM_DIALOG_KEY, api)

onBeforeUnmount(() => {
  api.destroyAll()
})
</script>

<template>
  <slot />
  <Teleport to="body">
    <template v-for="record in dialogs" :key="record.id">
      <Transition name="jm-modal" appear @after-leave="finalizeLeave(record)">
        <div
          v-if="record.visible"
          class="jm-ui-modal-root jm-ui-dialog-backdrop"
          @click="handleBackdropClick(record, $event)">
          <div
            :id="`jm-dialog-card-${record.id}`"
            class="jm-ui-dialog-card"
            role="alertdialog"
            aria-modal="true"
            :aria-labelledby="record.options.title ? `jm-dialog-title-${record.id}` : undefined"
            tabindex="-1">
            <header class="jm-ui-dialog-head">
              <div class="jm-ui-dialog-title-row">
                <span
                  v-if="record.options.showIcon !== false && record.options.type && record.options.type !== 'default'"
                  class="jm-ui-dialog-badge"
                  :class="`is-${record.options.type}`"
                  aria-hidden="true">
                  <JmIcon
                    :name="record.options.type === 'success' ? 'circle-check' : 'alert-circle'"
                    :size="18"
                    variant="duotone" />
                </span>
                <h2 v-if="record.options.title" :id="`jm-dialog-title-${record.id}`" class="jm-ui-dialog-title">
                  <RenderVNode :content="record.options.title" />
                </h2>
              </div>
              <button
                v-if="record.options.closable !== false"
                type="button"
                class="jm-ui-dialog-close"
                aria-label="关闭对话框"
                :disabled="record.loading"
                @click="handleCloseButton(record)">
                <JmIcon name="close" :size="16" />
              </button>
            </header>

            <div v-if="record.options.content" class="jm-ui-dialog-body">
              <RenderVNode :content="record.options.content" />
            </div>

            <footer v-if="record.options.positiveText || record.options.negativeText" class="jm-ui-dialog-footer">
              <JmButton
                v-if="record.options.negativeText"
                :type="record.options.negativeButtonProps?.type ?? 'default'"
                :secondary="record.options.negativeButtonProps?.secondary ?? true"
                :tertiary="record.options.negativeButtonProps?.tertiary"
                :quaternary="record.options.negativeButtonProps?.quaternary"
                :disabled="record.loading || Boolean(record.options.negativeButtonProps?.disabled)"
                @click="handleNegative(record, $event)">
                {{ record.options.negativeText }}
              </JmButton>
              <JmButton
                v-if="record.options.positiveText"
                :type="record.options.positiveButtonProps?.type ?? defaultPositiveType(record.options.type)"
                :secondary="record.options.positiveButtonProps?.secondary"
                :tertiary="record.options.positiveButtonProps?.tertiary"
                :quaternary="record.options.positiveButtonProps?.quaternary"
                :loading="record.loading"
                :disabled="Boolean(record.options.positiveButtonProps?.disabled)"
                @click="handlePositive(record, $event)">
                {{ record.options.positiveText }}
              </JmButton>
            </footer>
          </div>
        </div>
      </Transition>
    </template>
  </Teleport>
</template>
