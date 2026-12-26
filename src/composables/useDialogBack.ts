import { getCurrentInstance, getCurrentScope, onActivated, onDeactivated, onScopeDispose, onUnmounted } from 'vue'
import type { DialogApi, DialogOptions, DialogReactive } from 'naive-ui'
import { registerBackHandler } from './useAndroidBack.ts'

type DialogCallback = (event: MouseEvent, dialog: DialogReactive) => boolean | void | Promise<boolean | void>
type CancelCallback = (event: MouseEvent) => boolean | void

export type DialogTone = 'warning' | 'error' | 'info' | 'success'

type ManagedDialogApi = Pick<DialogApi, 'warning'> & Partial<Pick<DialogApi, 'error' | 'info' | 'success'>>

export type BackHandledDialogOptions = Omit<
  DialogOptions,
  'onPositiveClick' | 'onNegativeClick' | 'onClose' | 'onMaskClick' | 'onEsc' | 'onAfterLeave'
> & {
  /** 语义分级：error 用于删除/重置等不可逆高危操作，info 用于常规确认，默认 warning */
  tone?: DialogTone
  onPositiveClick?: DialogCallback
  onNegativeClick?: CancelCallback
  onClose?: () => boolean | void
  onMaskClick?: CancelCallback
  onEsc?: () => boolean | void
  onAfterLeave?: () => void
}

function defaultPositiveButtonType(tone: DialogTone): 'error' | 'primary' | 'warning' | 'success' {
  if (tone === 'error') return 'error'
  if (tone === 'info') return 'primary'
  if (tone === 'success') return 'success'
  return 'warning'
}

function openManagedDialog(
  api: ManagedDialogApi,
  options: BackHandledDialogOptions,
  track?: (detach: () => void) => () => void,
): Promise<boolean> {
  let settled = false
  let confirming = false
  let unregister: (() => void) | undefined
  let untrack: (() => void) | undefined
  let resolveResult!: (confirmed: boolean) => void
  const result = new Promise<boolean>((resolve) => {
    resolveResult = resolve
  })

  const settle = (confirmed: boolean) => {
    if (settled) return
    settled = true
    untrack?.()
    untrack = undefined
    unregister?.()
    unregister = undefined
    resolveResult(confirmed)
    instance.destroy()
  }

  const cancel = (event: MouseEvent, callback?: CancelCallback) => {
    if (settled) return true
    if (confirming) return false
    if (callback?.(event) === false) return false
    settle(false)
    return true
  }

  const cancelWithoutEvent = (callback?: () => boolean | void) => {
    if (settled || confirming) return false
    if (callback?.() === false) return false
    settle(false)
    return true
  }

  const detach = () => {
    unregister?.()
    unregister = undefined
    settle(false)
  }

  const attach = () => {
    if (settled || unregister) return
    unregister = registerBackHandler(() => {
      if (settled) return false
      if (confirming) return true
      settle(false)
      return true
    }, 100)
  }

  const { tone = 'warning', ...restOptions } = options
  const maskClosable = restOptions.maskClosable !== false
  const opener = typeof api[tone] === 'function' ? api[tone]!.bind(api) : api.warning.bind(api)
  const positiveButtonProps = restOptions.positiveButtonProps ?? { type: defaultPositiveButtonType(tone) }
  const instance = opener({
    ...restOptions,
    positiveButtonProps,
    // Naive UI 会忽略 onMaskClick 的返回值；关闭统一交给 settle。
    maskClosable: false,
    onPositiveClick: async (event: MouseEvent) => {
      if (settled || confirming) return false
      confirming = true
      instance.loading = true
      try {
        const accepted = await restOptions.onPositiveClick?.(event, instance)
        if (accepted === false) return false
        settle(true)
        return true
      } finally {
        confirming = false
        if (!settled) instance.loading = false
      }
    },
    onNegativeClick: (event: MouseEvent) => cancel(event, restOptions.onNegativeClick),
    onMaskClick: maskClosable ? (event: MouseEvent) => cancel(event, restOptions.onMaskClick) : restOptions.onMaskClick,
    onClose: () => cancelWithoutEvent(restOptions.onClose),
    // Escape 统一经 useAndroidBack 的捕获阶段处理，避免弹窗与全局同时关闭。
    onAfterLeave: () => {
      settle(false)
      restOptions.onAfterLeave?.()
    },
  })

  untrack = track?.(detach)
  attach()
  return result
}

/**
 * 让命令式弹窗的每条关闭路径都恰好结算一次。
 * 异步确认中返回只消费事件；返回 false 仍沿用 Naive UI 的保留弹窗语义。
 */
export function openDialogWithBack(api: ManagedDialogApi, options: BackHandledDialogOptions): Promise<boolean> {
  return openManagedDialog(api, options, (detach) => {
    if (getCurrentInstance()) {
      onDeactivated(detach)
      onUnmounted(detach)
    }
    if (getCurrentScope()) onScopeDispose(detach)
    return () => {}
  })
}

/**
 * 在组件 setup 顶层绑定生命周期，追踪该组件从事件回调打开的所有命令式弹窗，
 * 失活、卸载或作用域销毁时自动注销返回键并销毁残留弹窗。
 */
export function useDialogBack() {
  const activeDetachers = new Set<() => void>()
  let active = true
  let disposed = false

  const detachAll = () => {
    for (const detach of [...activeDetachers]) {
      detach()
    }
    activeDetachers.clear()
  }

  if (getCurrentInstance()) {
    onActivated(() => {
      active = true
    })
    onDeactivated(() => {
      active = false
      detachAll()
    })
    onUnmounted(() => {
      active = false
      disposed = true
      detachAll()
    })
  }
  if (getCurrentScope()) {
    onScopeDispose(() => {
      active = false
      disposed = true
      detachAll()
    })
  }

  return {
    openDialogWithBack(api: ManagedDialogApi, options: BackHandledDialogOptions): Promise<boolean> {
      if (disposed || !active) return Promise.resolve(false)
      return openManagedDialog(api, options, (detach) => {
        activeDetachers.add(detach)
        return () => {
          activeDetachers.delete(detach)
        }
      })
    },
  }
}
