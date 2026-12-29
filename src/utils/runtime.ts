/** 当前是否运行在 Tauri WebView 宿主中（浏览器离线调试或 Node 单测时为 false）。 */
export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}
