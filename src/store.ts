import { defineStore } from 'pinia'
import { commands, events } from './bindings.ts'
import { createConfiguration } from './store/configuration.ts'
import { createLibrary } from './store/library.ts'
import { createNavigation } from './store/navigation.ts'
import { createReading } from './store/reading.ts'
import { createSession } from './store/session.ts'
import { createTransfers } from './store/transfers.ts'

export const useStore = defineStore('store', () => {
  const navigation = createNavigation((): void => session.closeComicDetail())
  const session = createSession({
    openAccount: navigation.openAccount,
    getLibraryResetEpoch: (): number => library.downloadedLibraryResetEpoch.value,
  })
  const { handleArchiveSnapshot, handleArchiveEvent, handleImportsCommitted, applyCompletedDownload, ...library } =
    createLibrary(session.pickedComic, (): string | undefined => configuration.authoritativeConfig.value?.downloadDir)
  const { dismissCompletedComicProgresses, ...transfers } = createTransfers(
    applyCompletedDownload,
    (): string | undefined => configuration.authoritativeConfig.value?.downloadDir,
  )
  const configuration = createConfiguration({
    onDownloadDirectoryChanged: () => {
      library.invalidateDownloadedLibrary({ clear: true })
      void reading.switchReadingLibraryRoot(
        configuration.authoritativeConfig.value?.downloadDir ?? configuration.config.value?.downloadDir,
      )
    },
    onCredentialsChanged: () => {
      session.accountFormRevision.value++
    },
  })
  const reading = createReading(
    (): string | undefined =>
      configuration.authoritativeConfig.value?.downloadDir ?? configuration.config.value?.downloadDir,
  )

  function markComicRemoved(comicId: number, options?: { deletedFiles?: boolean }) {
    library.markComicRemoved(comicId)
    if (options?.deletedFiles) dismissCompletedComicProgresses(comicId)
  }

  const stateUnlisteners: Array<() => void> = []
  let stateReady: Promise<void> | undefined
  let stateListenerGeneration = 0

  function initStateListeners(): Promise<void> {
    if (stateReady) return stateReady
    const generation = ++stateListenerGeneration
    const localUnlisteners: Array<() => void> = []
    const register = async (listenPromise: Promise<() => void>): Promise<boolean> => {
      const unlisten = await listenPromise
      if (generation !== stateListenerGeneration) {
        unlisten()
        return false
      }
      localUnlisteners.push(unlisten)
      stateUnlisteners.push(unlisten)
      return true
    }
    const promise = (async () => {
      if (
        !(await register(
          events.configChangedEvent.listen(({ payload }) => {
            if (generation === stateListenerGeneration) configuration.applyConfig(payload.config)
          }),
        ))
      )
        return
      // 先订阅再启动页面。启动前提交的作品由首次扫描读入。
      if (
        !(await register(
          events.libraryImportsCommittedEvent.listen(({ payload }) => {
            if (
              generation === stateListenerGeneration &&
              payload.root === configuration.authoritativeConfig.value?.downloadDir
            ) {
              handleImportsCommitted(payload.revision)
            }
          }),
        ))
      )
        return
      if (
        !(await register(
          events.sessionChangedEvent.listen(({ payload }) => {
            if (generation === stateListenerGeneration) session.applySession(payload)
          }),
        ))
      )
        return
      if (
        !(await register(
          events.comicArchiveEvent.listen(({ payload }) => {
            if (generation === stateListenerGeneration) handleArchiveEvent(payload)
          }),
        ))
      )
        return
      if (
        !(await register(
          events.favoriteChangedEvent.listen(({ payload }) => {
            if (generation === stateListenerGeneration) session.handleFavoriteChangedEvent(payload)
          }),
        ))
      )
        return
      const archiveSnapshot = await commands.getArchiveSnapshot()
      if (generation !== stateListenerGeneration) return
      handleArchiveSnapshot(archiveSnapshot)
      const currentSession = await commands.getSession()
      if (generation !== stateListenerGeneration) return
      session.applySession(currentSession)
      const presets = await commands.getApiDomainPresets()
      if (generation !== stateListenerGeneration) return
      configuration.apiDomainPresets.value = presets
    })().catch((error) => {
      localUnlisteners.splice(0).forEach((unlisten) => unlisten())
      if (generation === stateListenerGeneration) {
        stateUnlisteners.length = 0
        stateReady = undefined
      }
      throw error
    })
    stateReady = promise
    return promise
  }

  function initBackgroundFailureListener(showFailure: (title: string, description: string) => void): () => void {
    let unlisten: (() => void) | undefined
    let active = true
    const recentFailures = new Map<string, number>()
    void events.backgroundFailureEvent
      .listen(({ payload }) => {
        if (!active) return
        const now = Date.now()
        for (const [key, at] of recentFailures) {
          if (now - at >= 10_000) recentFailures.delete(key)
        }
        if (recentFailures.has(payload.dedupeKey)) return
        recentFailures.set(payload.dedupeKey, now)
        showFailure(payload.title, payload.message)
      })
      .then(
        (stop) => {
          if (active) unlisten = stop
          else stop()
        },
        (error) => console.error('后台失败事件监听失败', error),
      )
    return () => {
      active = false
      unlisten?.()
    }
  }

  function disposeStateListeners() {
    stateListenerGeneration++
    stateUnlisteners.splice(0).forEach((unlisten) => unlisten())
    stateReady = undefined
  }

  return {
    ...configuration,
    ...session,
    ...navigation,
    ...reading,
    ...library,
    ...transfers,
    markComicRemoved,
    initStateListeners,
    disposeStateListeners,
    initBackgroundFailureListener,
  }
})
