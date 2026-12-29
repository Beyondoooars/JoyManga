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
  const { dismissCompletedComicProgresses, ...transfers } = createTransfers(applyCompletedDownload)
  const configuration = createConfiguration({
    onDownloadDirectoryChanged: () => library.invalidateDownloadedLibrary({ clear: true }),
    onCredentialsChanged: () => {
      session.accountFormRevision.value++
    },
  })
  const reading = createReading()

  function markComicRemoved(comicId: number, options?: { deletedFiles?: boolean }) {
    library.markComicRemoved(comicId)
    if (options?.deletedFiles) dismissCompletedComicProgresses(comicId)
  }

  const stateUnlisteners: Array<() => void> = []
  let stateReady: Promise<void> | undefined

  function initStateListeners(): Promise<void> {
    if (stateReady) return stateReady
    stateReady = (async () => {
      stateUnlisteners.push(
        await events.configChangedEvent.listen(({ payload }) => configuration.applyConfig(payload.config)),
      )
      // 先订阅再启动页面。启动前提交的作品由首次扫描读入。
      stateUnlisteners.push(
        await events.libraryImportsCommittedEvent.listen(({ payload }) => {
          if (payload.root === configuration.authoritativeConfig.value?.downloadDir) {
            handleImportsCommitted(payload.revision)
          }
        }),
      )
      stateUnlisteners.push(await events.sessionChangedEvent.listen(({ payload }) => session.applySession(payload)))
      stateUnlisteners.push(await events.comicArchiveEvent.listen(({ payload }) => handleArchiveEvent(payload)))
      stateUnlisteners.push(
        await events.favoriteChangedEvent.listen(({ payload }) => session.handleFavoriteChangedEvent(payload)),
      )
      if (events.credentialVaultChangedEvent) {
        stateUnlisteners.push(
          await events.credentialVaultChangedEvent.listen(({ payload }) =>
            session.applyCredentialVault(payload.status),
          ),
        )
      }
      handleArchiveSnapshot(await commands.getArchiveSnapshot())
      session.applySession(await commands.getSession())
      await session.refreshCredentialVault()
      configuration.apiDomainPresets.value = await commands.getApiDomainPresets()
    })().catch((error) => {
      stateUnlisteners.splice(0).forEach((unlisten) => unlisten())
      stateReady = undefined
      throw error
    })
    return stateReady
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
