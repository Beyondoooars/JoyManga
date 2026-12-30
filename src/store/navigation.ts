import { ref, watch } from 'vue'
import type { CurrentTabName } from '../types.ts'

export function createNavigation(closeComicDetail: () => void) {
  const currentTabName = ref<CurrentTabName>('search')
  /** 打开「我的」前所在的标签页，返回键/关闭时回到这里 */
  const accountReturnTab = ref<CurrentTabName>('search')
  const settingsReturnTab = ref<CurrentTabName>('search')
  const reloginRequested = ref(false)
  const downloadedSubTab = ref<'library' | 'transfers'>('library')
  const pendingSearchKeyword = ref<string>('')
  const searchResetNonce = ref(0)

  function resetSearchPane() {
    searchResetNonce.value++
  }

  // 详情打开时发现页已被 KeepAlive 停用，后续侧栏切页不再触发 onDeactivated。
  watch(
    currentTabName,
    (_, from) => {
      if (from === 'search') resetSearchPane()
    },
    { flush: 'sync' },
  )

  function openTransfers() {
    closeComicDetail()
    currentTabName.value = 'downloaded'
    downloadedSubTab.value = 'transfers'
  }

  /** 打开「我的」页（账号/登录/在线收藏），并记住来处以便返回。 */
  function openAccount(options?: { relogin?: boolean }) {
    if (options?.relogin) {
      reloginRequested.value = true
    }
    // 通过侧栏回到上一页时保留它原来的返回目标，避免设置与我的互相指向。
    if (
      currentTabName.value !== 'account' &&
      !(currentTabName.value === 'settings' && settingsReturnTab.value === 'account')
    ) {
      accountReturnTab.value = currentTabName.value
    }
    // 走 closeComicDetail 递增请求代数：否则在途的 openComic 返回后会把详情重新盖上来
    closeComicDetail()
    currentTabName.value = 'account'
  }

  function clearReloginRequest() {
    reloginRequested.value = false
  }

  /** 从「我的」返回之前的页面（未登录时点收藏进入的那一页）。 */
  function closeAccount() {
    if (currentTabName.value !== 'account') return false
    currentTabName.value = accountReturnTab.value === 'account' ? 'search' : accountReturnTab.value
    return true
  }

  /** 打开设置页，并记住来处以便返回键与顶部返回按钮回到刚离开的页面（如「我的」）。 */
  function openSettings() {
    if (
      currentTabName.value !== 'settings' &&
      !(currentTabName.value === 'account' && accountReturnTab.value === 'settings')
    ) {
      settingsReturnTab.value = currentTabName.value
    }
    closeComicDetail()
    currentTabName.value = 'settings'
  }

  /** 从设置返回来处；返回键与页面顶部返回按钮共用。 */
  function closeSettings() {
    if (currentTabName.value !== 'settings') return false
    currentTabName.value = settingsReturnTab.value === 'settings' ? 'search' : settingsReturnTab.value
    return true
  }

  function searchKeyword(keyword: string) {
    const trimmed = keyword.trim()
    if (!trimmed) return
    closeComicDetail()
    currentTabName.value = 'search'
    pendingSearchKeyword.value = trimmed
  }

  return {
    currentTabName,
    downloadedSubTab,
    openTransfers,
    openAccount,
    clearReloginRequest,
    reloginRequested,
    closeAccount,
    openSettings,
    closeSettings,
    pendingSearchKeyword,
    searchResetNonce,
    resetSearchPane,
    searchKeyword,
  }
}
