import { computed, ref, watch, type MaybeRefOrGetter, toValue } from 'vue'
import { useStore } from '../store.ts'
import { extractAvatarRelativePath, onlineAvatarProxyUrlFor, onlineCoverProxyUrlFor } from '../utils/imageCache.ts'
import { isTauriRuntime } from '../utils/runtime.ts'

/**
 * 统一的在线封面加载状态：
 * - 优先展示本地嵌入封面（`localCoverData`）；
 * - 启用软件内代理或直连失败时自动回退至 `jmimg://` 本地协议代理；
 * - 仅在已失败或处于代理回退状态时响应 `store.coverRetryEpoch` 重试，避免正常已加载图片无故闪刷。
 */
export function useOnlineComicCover(options: {
  comicId: MaybeRefOrGetter<number>
  localCoverData?: MaybeRefOrGetter<string | null | undefined>
}) {
  const store = useStore()
  const failed = ref(false)
  const triedProxy = ref(false)
  const retryNonce = ref(0)

  const src = computed(() => {
    const local = toValue(options.localCoverData)
    if (local) return local
    const id = toValue(options.comicId)
    if (id <= 0) return ''
    if (store.shouldProxyOnlineImages || triedProxy.value) {
      return onlineCoverProxyUrlFor(id, retryNonce.value)
    }
    return `https://${store.imageDomain}/media/albums/${id}_3x4.jpg`
  })

  function onError() {
    const local = toValue(options.localCoverData)
    const id = toValue(options.comicId)
    if (!local && id > 0 && !store.shouldProxyOnlineImages && !triedProxy.value && isTauriRuntime()) {
      triedProxy.value = true
      return
    }
    failed.value = true
  }

  watch(
    () =>
      [
        toValue(options.localCoverData),
        toValue(options.comicId),
        store.imageDomain,
        store.shouldProxyOnlineImages,
      ] as const,
    () => {
      retryNonce.value = 0
      triedProxy.value = false
      failed.value = false
    },
  )

  watch(
    () => store.coverRetryEpoch,
    (epoch) => {
      if (!failed.value && !triedProxy.value) return
      retryNonce.value = epoch
      triedProxy.value = false
      failed.value = false
    },
  )

  return { src, failed, onError }
}

/**
 * 统一的在线头像加载状态：直连失败时自动回退至 `jmimg://` 本地协议代理。
 */
export function useOnlineAvatar(photo: MaybeRefOrGetter<string | null | undefined>) {
  const store = useStore()
  const failed = ref(false)
  const triedProxy = ref(false)
  const retryNonce = ref(0)

  const relPath = computed(() => extractAvatarRelativePath(toValue(photo)))

  const src = computed(() => {
    const raw = toValue(photo)
    if (!raw) return ''
    const rel = relPath.value
    if (!rel) return raw
    if (store.shouldProxyOnlineImages || triedProxy.value) {
      return onlineAvatarProxyUrlFor(rel, retryNonce.value)
    }
    return `https://${store.imageDomain}/media/users/${rel}`
  })

  function onError() {
    if (relPath.value && !store.shouldProxyOnlineImages && !triedProxy.value && isTauriRuntime()) {
      triedProxy.value = true
      return
    }
    failed.value = true
  }

  watch(
    () => [toValue(photo), store.imageDomain, store.shouldProxyOnlineImages] as const,
    () => {
      retryNonce.value = 0
      triedProxy.value = false
      failed.value = false
    },
  )

  watch(
    () => store.coverRetryEpoch,
    (epoch) => {
      if (!failed.value && !triedProxy.value) return
      retryNonce.value = epoch
      triedProxy.value = false
      failed.value = false
    },
  )

  return { src, failed, onError }
}
