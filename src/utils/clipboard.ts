export interface ToastNotifier {
  success: (content: string) => unknown
  error: (content: string) => unknown
}

function copyViaExecCommand(text: string): boolean {
  if (typeof document === 'undefined' || !document.body) return false
  const textarea = document.createElement('textarea')
  textarea.value = text
  textarea.setAttribute('readonly', '')
  textarea.style.position = 'fixed'
  textarea.style.top = '-9999px'
  textarea.style.left = '-9999px'
  textarea.style.opacity = '0'
  document.body.appendChild(textarea)
  try {
    textarea.focus()
    textarea.select()
    textarea.setSelectionRange(0, text.length)
    return typeof document.execCommand === 'function' && document.execCommand('copy')
  } catch {
    return false
  } finally {
    textarea.remove()
  }
}

export async function copyText(text: string): Promise<boolean> {
  try {
    if (typeof window !== 'undefined' && typeof window.JmAndroid?.copyText === 'function') {
      if (window.JmAndroid.copyText(text)) return true
    }
  } catch {
    // 原生桥异常时继续尝试 Web 标准与 DOM 兜底
  }
  try {
    if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text)
      return true
    }
  } catch {
    // Android WebView 无剪贴板权限抛 NotAllowedError 时回退 execCommand
  }
  return copyViaExecCommand(text)
}

export async function copyPathWithToast(
  path: string,
  message: ToastNotifier,
  successText = '已复制到剪贴板',
): Promise<boolean> {
  if (await copyText(path)) {
    message.success(successText)
    return true
  }
  message.error('复制失败，请重试')
  return false
}
