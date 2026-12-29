import { ref } from 'vue'
import {
  commands,
  type Comic,
  type CredentialVaultStatus,
  type FavoriteChangedEvent,
  type GetFavoriteResult,
  type GetUserProfileRespData,
  type GetWeeklyResult,
  type LoginRespData,
  type SearchResult,
  type SessionChangedEvent,
} from '../bindings.ts'

const DEFAULT_CREDENTIAL_VAULT: CredentialVaultStatus = {
  hasCredentials: false,
  usernameHint: '',
  protectionMode: 'None',
  locked: false,
  autoLogin: false,
  cipherSuite: 'AES-256-GCM',
  kdf: '',
  updatedAt: null,
}

export function createSession(options: { openAccount: () => void; getLibraryResetEpoch: () => number }) {
  const sessionEpoch = ref(0)
  /** 会话或本地记住的账密变化时递增，供账号页等界面重新同步表单 */
  const accountFormRevision = ref(0)
  const favoriteStatuses = ref(new Map<number, boolean | undefined>())
  const favoritePending = ref(new Set<number>())
  const favoriteRevision = ref(0)
  const favoriteMutationRevisions = new Map<number, number>()
  const pickedComicFavoriteEpoch = ref<number>()
  const searchResultEpoch = ref<number>()
  const weeklyResultEpoch = ref<number>()
  const favoriteResultEpoch = ref<number>()
  const favoriteListStale = ref(false)
  const userProfile = ref<GetUserProfileRespData>()
  const credentialVault = ref<CredentialVaultStatus>({ ...DEFAULT_CREDENTIAL_VAULT })

  function applyCredentialVault(status: CredentialVaultStatus) {
    credentialVault.value = { ...status }
    accountFormRevision.value++
  }

  async function refreshCredentialVault() {
    if (typeof commands.getCredentialVaultStatus !== 'function') return credentialVault.value
    try {
      const status = await commands.getCredentialVaultStatus()
      if (status) applyCredentialVault(status)
    } catch (error) {
      console.error('刷新凭据保险箱状态失败', error)
    }
    return credentialVault.value
  }
  // 用户手动登录进行中：冷启动自动登录的重试必须让路，否则会用新的登录请求
  // 顶掉正在进行的会话（后端每次登录都会递增 auth_generation）。
  const manualLoginInProgress = ref(false)
  const pickedComic = ref<Comic>()
  const chapterDetailShowing = ref<boolean>(false)
  const getFavoriteResult = ref<GetFavoriteResult>()
  const searchResult = ref<SearchResult>()
  const getWeeklyResult = ref<GetWeeklyResult>()
  const pickedComicLibraryEpoch = ref(0)
  let pickedComicRequestGeneration = 0

  function applySession(data: SessionChangedEvent) {
    if (data.sessionEpoch < sessionEpoch.value) return
    if (data.sessionEpoch !== sessionEpoch.value) {
      favoriteStatuses.value.clear()
      favoritePending.value.clear()
      favoriteMutationRevisions.clear()
      favoriteRevision.value++
      getFavoriteResult.value = undefined
      favoriteListStale.value = false
      searchResult.value = undefined
      getWeeklyResult.value = undefined
      pickedComicFavoriteEpoch.value = undefined
      pickedComicRequestGeneration++
    }
    sessionEpoch.value = data.sessionEpoch
    userProfile.value = data.profile ?? undefined
    // 会话切换（登录/退出/过期）后，账号页表单需按最新状态重建
    accountFormRevision.value++
  }

  function applyLoginResult(data: LoginRespData) {
    applySession({ sessionEpoch: data.sessionEpoch, profile: data.profile })
    return data.switchedApiDomainMode
  }

  function recordFavorite(comicId: number, value: boolean, epoch: number, observedRevision = favoriteRevision.value) {
    if (epoch !== sessionEpoch.value || !userProfile.value) return
    if (observedRevision < (favoriteMutationRevisions.get(comicId) ?? 0)) return
    favoriteStatuses.value.set(comicId, value)
  }
  function applyFavoriteMutation(comicId: number, value: boolean, epoch: number) {
    if (epoch !== sessionEpoch.value || !userProfile.value) return
    favoriteMutationRevisions.set(comicId, ++favoriteRevision.value)
    favoriteStatuses.value.set(comicId, value)
  }

  async function setFavorite(comicId: number, desired: boolean) {
    // 未登录时跳到「我的」页登录（原先是弹窗，现在是与发现/书库同级的页面）
    if (!userProfile.value) {
      options.openAccount()
      return
    }
    if (favoritePending.value.has(comicId)) return
    const epoch = sessionEpoch.value
    favoritePending.value.add(comicId)
    try {
      const result = await commands.setFavoriteComic(comicId, desired, epoch)
      if (epoch !== sessionEpoch.value) return
      if (result.status === 'error') {
        favoriteStatuses.value.set(comicId, undefined)
        throw new Error(`${result.error.err_title}：${result.error.err_message}`)
      }
      applyFavoriteMutation(comicId, result.data.isFavorite, epoch)
      return result.data.isFavorite
    } finally {
      if (epoch === sessionEpoch.value) favoritePending.value.delete(comicId)
    }
  }

  function handleFavoriteChangedEvent(payload: FavoriteChangedEvent) {
    applyFavoriteMutation(payload.comicId, payload.isFavorite, payload.sessionEpoch)
    if (payload.sessionEpoch !== sessionEpoch.value || !getFavoriteResult.value) return
    // 账户收藏总数只由服务端资料刷新更新，不能用本地缓存猜测净变化。
    favoriteListStale.value = true
    if (payload.isFavorite) return
    const result = getFavoriteResult.value
    const previous = result.list.length
    result.list = result.list.filter((comic) => comic.id !== payload.comicId)
    const removed = previous - result.list.length
    if (removed > 0) result.total = Math.max(0, result.total - removed)
  }

  function showComic(comic: Comic, fromNetwork = false) {
    pickedComicRequestGeneration += 1
    pickedComic.value = comic
    pickedComicLibraryEpoch.value = options.getLibraryResetEpoch()
    pickedComicFavoriteEpoch.value = fromNetwork ? sessionEpoch.value : undefined
    if (fromNetwork) recordFavorite(comic.id, comic.is_favorite, sessionEpoch.value)
    chapterDetailShowing.value = true
  }

  /** 本地书库打开漫画详情后静默探测云端收藏状态，离线失败时忽略，不影响本地离线阅读。 */
  async function probeComicFavorite(comicId: number) {
    if (comicId <= 0 || !userProfile.value || favoriteStatuses.value.get(comicId) !== undefined) return
    const epoch = sessionEpoch.value
    const observedRevision = favoriteRevision.value
    try {
      const result = await commands.getComic(comicId)
      if (epoch !== sessionEpoch.value || result.status === 'error') return
      recordFavorite(comicId, result.data.is_favorite, epoch, observedRevision)
      if (pickedComic.value?.id === comicId) {
        pickedComic.value.is_favorite = result.data.is_favorite
        pickedComicFavoriteEpoch.value = epoch
      }
    } catch {
      // 离线查看本地书库时静默忽略网络探测错误
    }
  }

  /** 拉取指定漫画并更新详情数据；`revealDetail` 决定是否同时打开详情页。 */
  async function fetchPickedComic(comicId: number, revealDetail: boolean) {
    const generation = ++pickedComicRequestGeneration
    const epoch = sessionEpoch.value
    const observedRevision = favoriteRevision.value
    const libraryResetEpoch = options.getLibraryResetEpoch()
    const result = await commands.getComic(comicId)
    if (generation !== pickedComicRequestGeneration || epoch !== sessionEpoch.value) {
      return { status: 'stale' } as const
    }
    if (result.status === 'error') {
      return result
    }

    pickedComic.value = result.data
    pickedComicLibraryEpoch.value = libraryResetEpoch
    pickedComicFavoriteEpoch.value = epoch
    recordFavorite(comicId, result.data.is_favorite, epoch, observedRevision)
    if (revealDetail) {
      chapterDetailShowing.value = true
    }
    return result
  }

  async function openComic(comicId: number) {
    return fetchPickedComic(comicId, true)
  }

  function closeComicDetail() {
    pickedComicRequestGeneration++
    chapterDetailShowing.value = false
  }

  async function refreshPickedComic() {
    const comicId = pickedComic.value?.id
    if (comicId === undefined) {
      return { status: 'stale' } as const
    }
    // 刷新只更新详情数据，不改变可见性：请求期间用户可能已跳转到搜索结果，
    // 完成后不能把已关闭的详情页重新打开。
    return fetchPickedComic(comicId, false)
  }

  return {
    sessionEpoch,
    accountFormRevision,
    userProfile,
    credentialVault,
    applyCredentialVault,
    refreshCredentialVault,
    manualLoginInProgress,
    favoriteStatuses,
    favoritePending,
    favoriteRevision,
    pickedComicFavoriteEpoch,
    searchResultEpoch,
    weeklyResultEpoch,
    favoriteResultEpoch,
    favoriteListStale,
    applySession,
    applyLoginResult,
    recordFavorite,
    applyFavoriteMutation,
    setFavorite,
    handleFavoriteChangedEvent,
    getFavoriteResult,
    searchResult,
    getWeeklyResult,
    pickedComic,
    chapterDetailShowing,
    pickedComicLibraryEpoch,
    showComic,
    probeComicFavorite,
    openComic,
    closeComicDetail,
    refreshPickedComic,
  }
}
