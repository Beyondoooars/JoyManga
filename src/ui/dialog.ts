import { inject, reactive } from 'vue'
import { JM_DIALOG_KEY, type DialogApi, type DialogReactive } from './types.ts'

function createFallbackDialog(): DialogReactive {
  return reactive({
    loading: false,
    destroy() {},
  })
}

const fallbackDialogApi: DialogApi = {
  create: () => createFallbackDialog(),
  info: () => createFallbackDialog(),
  success: () => createFallbackDialog(),
  warning: () => createFallbackDialog(),
  error: () => createFallbackDialog(),
  destroyAll() {},
}

export function useDialog(): DialogApi {
  return inject(JM_DIALOG_KEY, fallbackDialogApi)
}
