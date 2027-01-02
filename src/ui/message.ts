import { inject, reactive } from 'vue'
import {
  JM_MESSAGE_KEY,
  type MessageApi,
  type MessageContent,
  type MessageReactive,
  type MessageType,
} from './types.ts'

function createFallbackMessage(type: MessageType, content: MessageContent): MessageReactive {
  return reactive({
    type,
    content,
    destroy() {},
  })
}

const fallbackMessageApi: MessageApi = {
  create: (content, options) => createFallbackMessage(options?.type ?? 'info', content),
  info: (content) => createFallbackMessage('info', content),
  success: (content) => createFallbackMessage('success', content),
  warning: (content) => createFallbackMessage('warning', content),
  error: (content) => createFallbackMessage('error', content),
  loading: (content) => createFallbackMessage('loading', content),
  destroyAll() {},
}

export function useMessage(): MessageApi {
  return inject(JM_MESSAGE_KEY, fallbackMessageApi)
}
