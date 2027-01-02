<script setup lang="ts">
import { computed, defineAsyncComponent, watch } from 'vue'
import type { Component } from 'vue'
import { JmAlert, JmButton, useMessage } from './ui/index.ts'
import JmIcon from './components/JmIcon.vue'
import JmBrandLogo from './components/JmBrandLogo.vue'
import { useStore } from './store.ts'
import type { CurrentTabName } from './types.ts'
import { handleRootBackExit, useBackHandler } from './composables/useAndroidBack.ts'
import { useAppBootstrap } from './composables/useAppBootstrap.ts'
import { useTheme } from './composables/useTheme.ts'
import { useLayoutTier } from './composables/useLayoutTier.ts'

const StorageOnboardingDialog = defineAsyncComponent(() => import('./dialogs/StorageOnboardingDialog.vue'))
const ReaderDialog = defineAsyncComponent(() => import('./dialogs/ReaderDialog.vue'))
const UpdateDialog = defineAsyncComponent(() => import('./dialogs/UpdateDialog.vue'))
const ChapterPane = defineAsyncComponent(() => import('./panes/ChapterPane.vue'))

const pageComponents: Record<CurrentTabName, Component> = {
  search: defineAsyncComponent(() => import('./panes/SearchPane.vue')),
  favorite: defineAsyncComponent(() => import('./panes/FavoritePane.vue')),
  downloaded: defineAsyncComponent(() => import('./panes/DownloadedPane/DownloadedPane.vue')),
  account: defineAsyncComponent(() => import('./panes/AccountPane.vue')),
  settings: defineAsyncComponent(() => import('./panes/SettingsPane.vue')),
}

const store = useStore()
const message = useMessage()
const { isDark, toggleTheme, syncSystemTheme } = useTheme()
const { isPhone, isTablet, isTabletLandscape, sidebarCollapsed, toggleSidebarCollapsed } = useLayoutTier()

/** 一级导航的四个核心页面；其余（详情、设置）在手机端为压栈二级页，在平板端共享常驻左侧栏 */
const MAIN_TABS: CurrentTabName[] = ['search', 'favorite', 'downloaded', 'account']

const bottomNavVisible = computed(
  () => isPhone.value && MAIN_TABS.includes(store.currentTabName) && !store.chapterDetailShowing,
)

/** 平板横屏支持展开/折叠，平板竖屏固定为 76px 窄轨 */
const sidebarRailMode = computed(() => !isTabletLandscape.value || sidebarCollapsed.value)

function navigateToTab(tab: CurrentTabName) {
  if (tab === 'account') {
    store.openAccount()
    return
  }
  if (tab === 'settings') {
    store.openSettings()
    return
  }
  store.closeComicDetail()
  if (store.currentTabName === tab && tab === 'downloaded') {
    store.downloadedSubTab = 'library'
  } else if (store.currentTabName === tab && tab === 'search') {
    store.resetSearchPane()
  }
  store.currentTabName = tab
}

const currentPaneComponent = computed(() => pageComponents[store.currentTabName])

useBackHandler(() => {
  if (store.activeReaderTarget !== null) {
    store.closeReader()
    return true
  }
  // 设置页自己注册了更高优先级的返回处理（先退二级面板再离开页面），这里只兜底
  if (store.currentTabName === 'settings') {
    return store.closeSettings()
  }
  if (store.chapterDetailShowing) {
    store.closeComicDetail()
    return true
  }
  if (store.currentTabName === 'downloaded' && store.downloadedSubTab === 'transfers') {
    store.downloadedSubTab = 'library'
    return true
  }
  if (store.closeAccount()) {
    return true
  }
  if (store.currentTabName === 'favorite' || store.currentTabName === 'downloaded') {
    store.currentTabName = 'search'
    return true
  }
  return handleRootBackExit((msg) => message.info(msg))
}, 1)

const { initializing, initializationError, storageOnboardingShowing, storageChoicePending, appReady, initializeApp } =
  useAppBootstrap({
    onNavigateToTab: navigateToTab,
  })

watch(
  appReady,
  (ready) => {
    if (ready) syncSystemTheme()
  },
  { immediate: true },
)

const activeTransferBadge = computed(() =>
  store.activeDownloadCount > 99 ? '99+' : store.activeDownloadCount > 0 ? String(store.activeDownloadCount) : '',
)
</script>

<template>
  <div v-if="appReady && store.config !== undefined" class="app-shell" :class="{ 'is-tablet': isTablet }">
    <JmAlert
      v-if="store.config?.apiDomainMigrationPending"
      class="shell-alert"
      type="warning"
      closable
      @close="store.config.apiDomainMigrationPending = false">
      已保留原线路设置
    </JmAlert>

    <div v-if="storageChoicePending && !storageOnboardingShowing" class="storage-prompt" role="status">
      <span>选好书库位置后才能打开外部漫画</span>
      <JmButton size="small" type="primary" secondary @click="storageOnboardingShowing = true">选择位置</JmButton>
    </div>
    <div class="shell-frame">
      <!-- 平板端常驻左侧导航：竖屏 76px 窄轨 / 横屏 220px 可折叠侧栏，底部固定一键深浅切换与设置 -->
      <aside v-if="isTablet" class="app-sidebar" :class="{ 'is-rail': sidebarRailMode }" aria-label="主导航">
        <div class="sidebar-brand">
          <div class="brand-identity">
            <JmBrandLogo :size="sidebarRailMode ? 36 : 34" />
            <span v-if="!sidebarRailMode" class="brand-name">JoyManga</span>
          </div>
          <button
            v-if="isTabletLandscape"
            type="button"
            class="sidebar-collapse-btn"
            :aria-label="sidebarCollapsed ? '展开导航栏' : '收起导航栏'"
            :title="sidebarCollapsed ? '展开导航栏' : '收起导航栏'"
            @click="toggleSidebarCollapsed">
            <JmIcon name="panel-left" :size="18" />
          </button>
        </div>

        <nav class="sidebar-nav">
          <button
            type="button"
            class="sidebar-item"
            :class="{ 'is-active': !store.chapterDetailShowing && store.currentTabName === 'search' }"
            :aria-current="!store.chapterDetailShowing && store.currentTabName === 'search' ? 'page' : undefined"
            title="发现"
            @click="navigateToTab('search')">
            <span class="sidebar-icon">
              <JmIcon
                name="compass"
                :size="21"
                :variant="!store.chapterDetailShowing && store.currentTabName === 'search' ? 'solid' : 'outline'" />
            </span>
            <span class="sidebar-label">发现</span>
          </button>

          <button
            type="button"
            class="sidebar-item"
            :class="{ 'is-active': !store.chapterDetailShowing && store.currentTabName === 'favorite' }"
            :aria-current="!store.chapterDetailShowing && store.currentTabName === 'favorite' ? 'page' : undefined"
            title="收藏"
            @click="navigateToTab('favorite')">
            <span class="sidebar-icon">
              <JmIcon
                name="heart"
                :size="21"
                :variant="!store.chapterDetailShowing && store.currentTabName === 'favorite' ? 'solid' : 'outline'" />
            </span>
            <span class="sidebar-label">收藏</span>
          </button>

          <button
            type="button"
            class="sidebar-item"
            :class="{ 'is-active': !store.chapterDetailShowing && store.currentTabName === 'downloaded' }"
            :aria-current="!store.chapterDetailShowing && store.currentTabName === 'downloaded' ? 'page' : undefined"
            title="书库"
            @click="navigateToTab('downloaded')">
            <span class="sidebar-icon">
              <JmIcon
                name="books"
                :size="21"
                :variant="!store.chapterDetailShowing && store.currentTabName === 'downloaded' ? 'solid' : 'outline'" />
              <span v-if="sidebarRailMode && activeTransferBadge" class="rail-badge">{{ activeTransferBadge }}</span>
            </span>
            <span class="sidebar-label">书库</span>
            <span v-if="!sidebarRailMode && activeTransferBadge" class="sidebar-badge">{{ activeTransferBadge }}</span>
          </button>

          <button
            type="button"
            class="sidebar-item"
            :class="{ 'is-active': !store.chapterDetailShowing && store.currentTabName === 'account' }"
            :aria-current="!store.chapterDetailShowing && store.currentTabName === 'account' ? 'page' : undefined"
            title="我的"
            @click="navigateToTab('account')">
            <span class="sidebar-icon">
              <JmIcon
                name="user"
                :size="21"
                :variant="!store.chapterDetailShowing && store.currentTabName === 'account' ? 'solid' : 'outline'" />
            </span>
            <span class="sidebar-label">我的</span>
          </button>
        </nav>

        <div class="sidebar-footer">
          <button
            v-if="!sidebarRailMode"
            type="button"
            class="sidebar-theme-card"
            role="switch"
            :aria-checked="isDark"
            :aria-label="isDark ? '深色模式，点击切换为浅色' : '浅色模式，点击切换为深色'"
            @click="toggleTheme">
            <span class="theme-card-left">
              <JmIcon :name="isDark ? 'moon' : 'sun'" :size="18" variant="duotone" class="theme-card-icon" />
              <span class="theme-card-text">{{ isDark ? '深色模式' : '浅色模式' }}</span>
            </span>
            <span class="theme-switch-track" :class="{ 'is-dark': isDark }" aria-hidden="true">
              <span class="theme-switch-thumb"></span>
            </span>
          </button>

          <button
            v-else
            type="button"
            class="rail-utility-btn is-theme"
            :aria-label="isDark ? '切换到浅色模式' : '切换到深色模式'"
            :title="isDark ? '切换到浅色模式' : '切换到深色模式'"
            @click="toggleTheme">
            <JmIcon :name="isDark ? 'sun' : 'moon'" :size="20" :variant="isDark ? 'duotone' : 'solid'" />
          </button>

          <button
            type="button"
            class="sidebar-item is-settings"
            :class="{ 'is-active': !store.chapterDetailShowing && store.currentTabName === 'settings' }"
            :aria-current="!store.chapterDetailShowing && store.currentTabName === 'settings' ? 'page' : undefined"
            aria-label="应用设置"
            title="应用设置"
            @click="navigateToTab('settings')">
            <span class="sidebar-icon">
              <JmIcon
                name="settings"
                :size="20"
                :variant="!store.chapterDetailShowing && store.currentTabName === 'settings' ? 'duotone' : 'outline'" />
            </span>
            <span class="sidebar-label">设置</span>
          </button>
        </div>
      </aside>

      <!-- 主内容区：平板自然铺满右侧剩余全宽，手机纵向铺满 -->
      <main class="app-body">
        <KeepAlive>
          <ChapterPane v-if="store.chapterDetailShowing" key="chapter-detail" @back="store.closeComicDetail" />
          <component
            v-else
            :is="currentPaneComponent"
            :key="store.currentTabName"
            @open-login="store.openAccount({ relogin: true })"
            @back="store.closeSettings"
            @open-transfers="store.openTransfers()" />
        </KeepAlive>
      </main>
    </div>

    <!-- 手机端底部导航：发现 / 收藏 / 书库 / 我的 -->
    <nav v-if="bottomNavVisible" class="app-tabbar" aria-label="主导航">
      <button
        type="button"
        class="tab-item"
        :class="{ 'is-active': store.currentTabName === 'search' }"
        :aria-current="store.currentTabName === 'search' ? 'page' : undefined"
        @click="navigateToTab('search')">
        <span class="tab-icon">
          <JmIcon name="compass" :size="21" :variant="store.currentTabName === 'search' ? 'solid' : 'outline'" />
        </span>
        <span class="tab-label">发现</span>
      </button>

      <button
        type="button"
        class="tab-item"
        :class="{ 'is-active': store.currentTabName === 'favorite' }"
        :aria-current="store.currentTabName === 'favorite' ? 'page' : undefined"
        @click="navigateToTab('favorite')">
        <span class="tab-icon">
          <JmIcon name="heart" :size="21" :variant="store.currentTabName === 'favorite' ? 'solid' : 'outline'" />
        </span>
        <span class="tab-label">收藏</span>
      </button>

      <button
        type="button"
        class="tab-item"
        :class="{ 'is-active': store.currentTabName === 'downloaded' }"
        :aria-current="store.currentTabName === 'downloaded' ? 'page' : undefined"
        @click="navigateToTab('downloaded')">
        <span class="tab-icon">
          <JmIcon name="books" :size="21" :variant="store.currentTabName === 'downloaded' ? 'solid' : 'outline'" />
          <span v-if="activeTransferBadge" class="tab-badge">{{ activeTransferBadge }}</span>
        </span>
        <span class="tab-label">书库</span>
      </button>

      <button
        type="button"
        class="tab-item"
        :class="{ 'is-active': store.currentTabName === 'account' }"
        :aria-current="store.currentTabName === 'account' ? 'page' : undefined"
        @click="navigateToTab('account')">
        <span class="tab-icon">
          <JmIcon name="user" :size="21" :variant="store.currentTabName === 'account' ? 'solid' : 'outline'" />
        </span>
        <span class="tab-label">我的</span>
      </button>
    </nav>

    <!-- Modals and Dialogs -->
    <StorageOnboardingDialog v-if="storageOnboardingShowing" v-model:show="storageOnboardingShowing" />
    <ReaderDialog v-if="store.activeReaderTarget" />
    <UpdateDialog />
  </div>

  <div v-else-if="initializationError" class="app-loading" role="alert">
    <JmBrandLogo :size="68" class="loading-logo" />
    <div class="loading-copy">
      <strong>初始化失败</strong>
      <span>{{ initializationError }}</span>
    </div>
    <JmButton type="primary" :loading="initializing" @click="initializeApp">重试</JmButton>
  </div>

  <div v-else class="app-loading" aria-live="polite">
    <JmBrandLogo :size="68" class="loading-logo is-pulsing" />
    <div class="loading-bar"><i></i></div>
  </div>
</template>

<style scoped>
.app-shell {
  display: flex;
  width: 100%;
  height: 100vh;
  height: 100dvh;
  flex-direction: column;
  overflow: hidden;
  background: var(--jm-bg);
  color: var(--jm-text);
  animation: shell-fade-in var(--jm-dur-base) var(--jm-ease-out);
}

@keyframes shell-fade-in {
  from {
    opacity: 0;
  }
}

.shell-alert {
  flex: 0 0 auto;
  padding-top: calc(8px + var(--safe-top));
  border-radius: 0;
}

.storage-prompt {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 10px;
  padding: calc(6px + var(--safe-top)) 12px 6px;
  background: var(--jm-brand-soft);
  font-size: var(--jm-fs-sm);
}
.storage-prompt span {
  min-width: 0;
}
.shell-frame {
  display: flex;
  min-width: 0;
  min-height: 0;
  flex: 1 1 auto;
  flex-direction: column;
  overflow: hidden;
}

.app-shell.is-tablet .shell-frame {
  flex-direction: row;
}

/* ==========================================================================
   平板端左侧固定满屏导航栏（横屏 220px 可折叠 / 竖屏 76px 窄轨）
   ========================================================================== */
.app-sidebar {
  display: flex;
  width: 220px;
  height: 100%;
  flex: 0 0 auto;
  flex-direction: column;
  padding: calc(16px + var(--safe-top)) 14px calc(16px + var(--safe-bottom));
  border-right: 1px solid var(--jm-line);
  background: var(--jm-surface);
  transition: width 180ms var(--jm-ease-out);
}

.app-sidebar.is-rail {
  width: 76px;
  padding: calc(14px + var(--safe-top)) 10px calc(14px + var(--safe-bottom));
  align-items: center;
}

.sidebar-brand {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  margin-bottom: 20px;
  padding: 2px 4px;
}

.app-sidebar.is-rail .sidebar-brand {
  flex-direction: column;
  gap: 10px;
  padding: 0;
}

.brand-identity {
  display: flex;
  min-width: 0;
  align-items: center;
  gap: 10px;
}

.brand-name {
  color: var(--jm-text);
  font-size: 18px;
  font-weight: 700;
  letter-spacing: -0.02em;
  white-space: nowrap;
}

.sidebar-collapse-btn {
  display: inline-flex;
  width: 34px;
  height: 34px;
  flex: 0 0 auto;
  align-items: center;
  justify-content: center;
  padding: 0;
  color: var(--jm-text-3);
  border: 1px solid transparent;
  border-radius: var(--jm-r-sm);
  background: transparent;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out);
}

.sidebar-collapse-btn:hover {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
}

.sidebar-nav {
  display: flex;
  flex: 1 1 auto;
  flex-direction: column;
  gap: 6px;
  width: 100%;
}

.sidebar-item {
  display: flex;
  width: 100%;
  height: 46px;
  align-items: center;
  gap: 12px;
  padding: 0 14px;
  color: var(--jm-text-2);
  border: 1px solid transparent;
  border-radius: var(--jm-r-md);
  background: transparent;
  font-size: 15px;
  font-weight: 600;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.sidebar-item:hover {
  color: var(--jm-text);
  background: var(--jm-sunken);
}

.sidebar-item:active {
  transform: scale(0.97);
}

.sidebar-item.is-active {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
  font-weight: 700;
}

.app-sidebar.is-rail .sidebar-item {
  height: auto;
  flex-direction: column;
  justify-content: center;
  gap: 3px;
  padding: 8px 4px;
}

.app-sidebar.is-rail .sidebar-item.is-settings {
  width: 44px;
  height: 44px;
  padding: 0;
  border-radius: var(--jm-r-pill);
}

.app-sidebar.is-rail .sidebar-item.is-settings .sidebar-label {
  display: none;
}

.sidebar-icon {
  position: relative;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex: 0 0 auto;
}

.sidebar-label {
  flex: 1 1 auto;
  text-align: left;
  white-space: nowrap;
}

.app-sidebar.is-rail .sidebar-label {
  flex: 0 0 auto;
  font-size: 11px;
  line-height: 1.2;
  text-align: center;
}

.sidebar-badge {
  display: inline-flex;
  min-width: 22px;
  height: 22px;
  align-items: center;
  justify-content: center;
  padding: 0 6px;
  color: #fff;
  border-radius: var(--jm-r-pill);
  background: var(--jm-accent);
  font-size: 12px;
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.rail-badge {
  position: absolute;
  top: -6px;
  right: -10px;
  display: flex;
  min-width: 17px;
  height: 17px;
  align-items: center;
  justify-content: center;
  padding: 0 4px;
  color: #fff;
  border: 1.5px solid var(--jm-surface);
  border-radius: var(--jm-r-pill);
  background: var(--jm-accent);
  font-size: 10px;
  font-weight: 700;
  line-height: 1;
  font-variant-numeric: tabular-nums;
}

.sidebar-footer {
  display: flex;
  width: 100%;
  flex-direction: column;
  gap: 8px;
  padding-top: 14px;
  border-top: 1px solid var(--jm-line);
}

.app-sidebar.is-rail .sidebar-footer {
  align-items: center;
}

.sidebar-theme-card {
  display: flex;
  width: 100%;
  height: 46px;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 0 12px;
  color: var(--jm-text);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-md);
  background: var(--jm-sunken);
  cursor: pointer;
  transition:
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.sidebar-theme-card:hover {
  border-color: var(--jm-brand-border);
}

.sidebar-theme-card:active {
  transform: scale(0.98);
}

.theme-card-left {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.theme-card-icon {
  color: var(--jm-brand);
  flex: 0 0 auto;
}

.theme-card-text {
  font-size: 14px;
  font-weight: 600;
  white-space: nowrap;
}

.theme-switch-track {
  position: relative;
  display: inline-flex;
  width: 40px;
  height: 22px;
  flex: 0 0 auto;
  align-items: center;
  padding: 2px;
  border-radius: var(--jm-r-pill);
  background: var(--jm-line-strong);
  transition: background-color 180ms var(--jm-ease-out);
}

.theme-switch-track.is-dark {
  background: var(--jm-brand);
}

.theme-switch-thumb {
  width: 18px;
  height: 18px;
  border-radius: var(--jm-r-pill);
  background: #fff;
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.22);
  transform: translateX(0);
  transition: transform 180ms var(--jm-ease-out);
}

.theme-switch-track.is-dark .theme-switch-thumb {
  transform: translateX(18px);
}

.rail-utility-btn {
  display: inline-flex;
  width: 44px;
  height: 44px;
  align-items: center;
  justify-content: center;
  padding: 0;
  color: var(--jm-brand);
  border: 1px solid var(--jm-brand-border);
  border-radius: var(--jm-r-pill);
  background: var(--jm-brand-soft);
  cursor: pointer;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.rail-utility-btn:hover {
  background: var(--jm-brand-tint);
}

.rail-utility-btn:active {
  transform: scale(0.93);
}

/* 主内容区 */
.app-body {
  position: relative;
  display: flex;
  min-width: 0;
  min-height: 0;
  flex: 1 1 auto;
  flex-direction: column;
  overflow: hidden;
  background: var(--jm-bg);
}

.app-body > * {
  height: 100%;
  animation: pane-enter var(--jm-dur-base) var(--jm-ease-out);
}

@keyframes pane-enter {
  from {
    opacity: 0;
    transform: translateY(4px);
  }
}

/* ==========================================================================
   手机端底部导航：56px + 安全区，四等分
   ========================================================================== */
.app-tabbar {
  display: flex;
  height: calc(var(--jm-nav-h) + var(--safe-bottom));
  flex: 0 0 auto;
  align-items: stretch;
  padding: 0 6px var(--safe-bottom);
  border-top: 1px solid var(--jm-line);
  background: var(--jm-surface);
}

.tab-item {
  display: flex;
  flex: 1 1 0;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 2px;
  padding: 5px 0 6px;
  color: var(--jm-text-3);
  border: 0;
  background: transparent;
  cursor: pointer;
  transition: color var(--jm-dur-fast) var(--jm-ease-out);
  -webkit-tap-highlight-color: transparent;
}

.tab-icon {
  position: relative;
  display: grid;
  width: 48px;
  height: 28px;
  place-items: center;
  border-radius: var(--jm-r-pill);
  transition:
    background-color var(--jm-dur-base) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.tab-item.is-active {
  color: var(--jm-brand);
}

.tab-item.is-active .tab-icon {
  background: var(--jm-brand-soft);
}

.tab-item:active .tab-icon {
  transform: scale(0.92);
}

.tab-label {
  font-size: 11px;
  font-weight: 600;
  line-height: 1.2;
}

.tab-item.is-active .tab-label {
  font-weight: 700;
}

.tab-badge {
  position: absolute;
  top: -3px;
  right: 4px;
  display: flex;
  min-width: 17px;
  height: 17px;
  align-items: center;
  justify-content: center;
  padding: 0 4px;
  color: #fff;
  border: 1.5px solid var(--jm-surface);
  border-radius: var(--jm-r-pill);
  background: var(--jm-accent);
  font-size: 10px;
  font-weight: 700;
  line-height: 1;
  font-variant-numeric: tabular-nums;
}

/* 加载 / 错误 */
.app-loading {
  display: flex;
  width: 100%;
  height: 100%;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 18px;
  padding: 32px;
  color: var(--jm-text);
  background: var(--jm-bg);
}

.loading-logo {
  border-radius: var(--jm-r-xl);
  box-shadow: var(--jm-shadow-2);
}

.loading-logo.is-pulsing {
  animation: loading-breathe 1.8s var(--jm-ease-in-out) infinite;
}

.loading-copy {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 6px;
}

.loading-copy strong {
  font-size: 18px;
  font-weight: 700;
  letter-spacing: -0.02em;
}

.loading-copy span {
  max-width: 280px;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-sm);
  text-align: center;
  line-height: 1.6;
  overflow-wrap: anywhere;
}

.loading-bar {
  width: 132px;
  height: 3px;
  overflow: hidden;
  border-radius: var(--jm-r-pill);
  background: var(--jm-line);
}

.loading-bar i {
  display: block;
  width: 42%;
  height: 100%;
  border-radius: inherit;
  background: var(--jm-brand);
  animation: loading-slide 1.1s ease-in-out infinite alternate;
}

@keyframes loading-slide {
  from {
    transform: translateX(0);
  }
  to {
    transform: translateX(138%);
  }
}

@keyframes loading-breathe {
  0%,
  100% {
    transform: scale(1);
    opacity: 1;
  }
  50% {
    transform: scale(0.94);
    opacity: 0.82;
  }
}
</style>
