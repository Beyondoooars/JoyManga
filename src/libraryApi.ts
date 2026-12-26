import { commands, type CommandError } from './bindings.ts'
import { onOpenFile } from './utils/androidStorage.ts'
import { getErrorMessage } from './utils/errors.ts'

type CommandResult<T> = Promise<{ status: 'ok'; data: T } | { status: 'error'; error: CommandError }>

async function call<T>(command: CommandResult<T>): Promise<T> {
  // typedError 对 CommandError 返回 error 对象，但 IPC 自身异常直接抛 Error。
  const result = await command
  if (result.status === 'error') {
    throw Object.assign(new Error(`${result.error.err_title}：${result.error.err_message}`), { cause: result.error })
  }
  return result.data
}

export type { ImportReport } from './bindings.ts'

export const libraryApi = {
  importComics: (paths: string[], expectedRoot: string, forReading = false) =>
    call(commands.importLocalComics(paths, expectedRoot, forReading)),
  removeComic: (comicId: number, deleteFiles: boolean, expectedRoot: string) =>
    call<null>(commands.removeLibraryComic(comicId, deleteFiles, expectedRoot)),
}

/**
 * 监听「用 JoyManga 打开 CBZ」，串行处理文件并清理原生暂存目录。
 *
 * 连续打开多个文件时串行执行，避免多个批次同时扫描书库、互相把对方刚导入的
 * 记录当成已存在而跳过。返回取消订阅函数。
 */
export function onOpenExternalComic<T>(handler: {
  capture: () => T
  onOpen: (path: string, context: T) => Promise<void>
  onError: (message: string) => void
}): () => void {
  let queue = Promise.resolve()
  return onOpenFile(({ id, path }) => {
    const context = handler.capture()
    queue = queue.then(async () => {
      try {
        await handler.onOpen(path, context)
      } catch (error) {
        const cause: unknown = error instanceof Error && 'cause' in error ? error.cause : undefined
        if (typeof cause === 'object' && cause !== null && 'kind' in cause && cause.kind === 'Cancelled') return
        try {
          handler.onError(getErrorMessage(error))
        } catch (handlerError) {
          console.error('外部漫画导入错误处理失败', handlerError)
        }
      } finally {
        // 导入会把文件复制进书库，暂存副本没有保留价值
        try {
          if (id) window.JmAndroid?.discardImports(id)
        } catch (error) {
          console.error('清理外部漫画暂存文件失败', error)
        }
      }
    })
  })
}
