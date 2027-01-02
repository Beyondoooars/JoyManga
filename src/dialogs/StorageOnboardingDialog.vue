<script setup lang="ts">
import { onBeforeUnmount, ref } from 'vue'
import JmIcon from '../components/JmIcon.vue'
import { JmButton, JmModal, useMessage } from '../ui/index.ts'
import { commands } from '../bindings.ts'
import { useStore } from '../store.ts'
import { formatCommandError, getErrorMessage } from '../utils/errors.ts'
import {
  canWritePublicDownloads,
  downloadsPath,
  hasAllFilesAccess,
  libraryPath,
  onPermissionResult,
  requestAllFilesAccess,
  supportsPublicStorage,
} from '../utils/androidStorage.ts'
import { useBackHandler } from '../composables/useAndroidBack.ts'

const show = defineModel<boolean>('show', { required: true })
const store = useStore()
const message = useMessage()
const initializing = ref(false)
// Android 10 没有可用的公共存储授权，直接隐藏该选项，避免用户点进死路
const publicStorageAvailable = supportsPublicStorage()

useBackHandler(() => {
  if (!show.value) return false
  show.value = false
  return true
}, 60)

/** 点击「授权」后注册：从系统设置回到应用（或收到运行时权限结果）时复查权限，通过则完成公共下载初始化 */
let stopWatchingAuthorization: (() => void) | undefined

function clearAuthorizationWatcher() {
  stopWatchingAuthorization?.()
  stopWatchingAuthorization = undefined
}

async function initializeWith(path: string, successText: string): Promise<boolean> {
  if (initializing.value) return false
  initializing.value = true
  try {
    const result = await commands.initializeAndroidStorage(path, null)
    if (result.status === 'error') {
      message.error(formatCommandError(result.error))
      return false
    }
    store.applyConfig(result.data)
    message.success(successText)
    clearAuthorizationWatcher()
    show.value = false
    return true
  } catch (error) {
    message.error(getErrorMessage(error))
    return false
  } finally {
    initializing.value = false
  }
}

function authorizePublicDownloads() {
  if (initializing.value) return
  clearAuthorizationWatcher()
  const tryInitialize = () => {
    if (!show.value || !hasAllFilesAccess()) return
    // 权限已授予但公共目录不可写：留在引导里提示用户改用应用专用目录
    if (!canWritePublicDownloads()) {
      message.warning('公共下载目录当前不可写，请改用应用专用目录')
      return
    }
    void initializeWith(downloadsPath(), '漫画将保存到公共下载')
  }
  // 系统设置页返回：WebView 可见性变化；API 29 以下的运行时权限：原生回传 jm-permission-result。
  // 两条路径都必须显式移除监听，否则每次回到前台都会重复初始化并改写配置。
  const onVisibilityChange = () => {
    if (document.visibilityState === 'visible') tryInitialize()
  }
  const removePermissionListener = onPermissionResult((granted) => {
    if (granted) tryInitialize()
  })
  document.addEventListener('visibilitychange', onVisibilityChange)
  stopWatchingAuthorization = () => {
    document.removeEventListener('visibilitychange', onVisibilityChange)
    removePermissionListener()
  }
  if (hasAllFilesAccess()) {
    tryInitialize()
    return
  }
  requestAllFilesAccess()
  message.info('请在系统设置中授予「所有文件访问」，返回应用后自动完成')
}

function useAppStorage() {
  void initializeWith(libraryPath(), '漫画将保存到应用专用目录')
}

onBeforeUnmount(clearAuthorizationWatcher)
</script>

<template>
  <JmModal v-model:show="show" :auto-focus="true" :trap-focus="true">
    <div class="onboarding-shell" role="dialog" aria-modal="true" aria-labelledby="onboarding-title">
      <header class="onboarding-header">
        <h2 id="onboarding-title">
          <JmIcon name="folder-open" :size="19" variant="duotone" aria-hidden="true" />
          选择保存位置
        </h2>
        <button class="onboarding-close" type="button" aria-label="关闭存储位置引导" @click="show = false">
          <JmIcon name="close" :size="18" aria-hidden="true" />
        </button>
      </header>
      <div class="onboarding-body">
        <div v-if="publicStorageAvailable" class="onboarding-option">
          <h3>
            <JmIcon name="shield-check" :size="18" variant="duotone" aria-hidden="true" />
            公共下载（推荐）
          </h3>
          <p>
            保存在
            <strong>Download/JoyManga</strong>
            ，卸载不丢失（需授权）
          </p>
        </div>
        <div class="onboarding-option">
          <h3>应用目录</h3>
          <p>无需权限，卸载应用时一并清除</p>
        </div>
      </div>
      <footer class="onboarding-footer">
        <JmButton
          v-if="publicStorageAvailable"
          type="primary"
          :loading="initializing"
          @click="authorizePublicDownloads">
          使用公共下载
        </JmButton>
        <JmButton
          :type="publicStorageAvailable ? 'default' : 'primary'"
          :secondary="publicStorageAvailable"
          :loading="initializing"
          @click="useAppStorage">
          使用应用目录
        </JmButton>
        <button class="onboarding-skip" type="button" :disabled="initializing" @click="show = false">跳过</button>
      </footer>
    </div>
  </JmModal>
</template>

<style scoped>
.onboarding-shell {
  width: min(500px, calc(100vw - 28px));
  display: flex;
  flex-direction: column;
  max-height: calc(100vh - 28px);
  max-height: calc(100dvh - 28px);
  overflow-y: auto;
  color: var(--jm-text);
  background: var(--jm-surface);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-xl);
  box-shadow: var(--jm-shadow-modal);
}
.onboarding-header {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 14px 18px;
  border-bottom: 1px solid var(--jm-line);
}
.onboarding-header h2 {
  display: flex;
  align-items: center;
  gap: 8px;
  margin: 0;
  font-size: var(--jm-fs-title);
  font-weight: 700;
}
.onboarding-header h2 svg {
  color: var(--jm-brand);
}
.onboarding-close {
  display: grid;
  place-items: center;
  width: 36px;
  height: 36px;
  padding: 0;
  border: 0;
  border-radius: var(--jm-r-sm);
  background: transparent;
  color: var(--jm-text-2);
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}
.onboarding-close:hover {
  background: var(--jm-brand-soft);
  color: var(--jm-brand);
}
.onboarding-close:active {
  transform: scale(0.93);
}
.onboarding-close:focus-visible {
  outline: 2px solid var(--jm-brand);
  outline-offset: -2px;
}
.onboarding-body {
  display: grid;
  gap: 12px;
  padding: 16px 18px;
}
.onboarding-option {
  padding: 12px 14px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-md);
  background: var(--jm-sunken);
}
.onboarding-option h3 {
  display: flex;
  align-items: center;
  gap: 8px;
  margin: 0 0 6px;
  font-size: var(--jm-fs-body);
  font-weight: 700;
}
.onboarding-option h3 svg {
  color: var(--jm-brand);
}
.onboarding-option p {
  margin: 0;
  color: var(--jm-text-2);
  font-size: var(--jm-fs-sm);
  line-height: 1.65;
  overflow-wrap: anywhere;
}
.onboarding-option p strong {
  color: var(--jm-text);
  font-family: var(--jm-font-mono);
}
.onboarding-footer {
  display: grid;
  gap: 10px;
  padding: 14px 18px calc(14px + env(safe-area-inset-bottom, 0px));
  border-top: 1px solid var(--jm-line);
}
.onboarding-footer :deep(.jm-ui-btn) {
  min-height: 44px;
}
.onboarding-skip {
  min-height: 38px;
  border: 0;
  border-radius: var(--jm-r-sm);
  background: transparent;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-sm);
  font-weight: 500;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}
.onboarding-skip:not(:disabled):hover {
  color: var(--jm-text);
}
.onboarding-skip:not(:disabled):active {
  transform: scale(0.97);
}
.onboarding-skip:focus-visible {
  outline: 2px solid var(--jm-brand);
  outline-offset: -2px;
}
@media (pointer: coarse) {
  .onboarding-close {
    width: 42px;
    height: 42px;
  }
}
@media (max-width: 600px) {
  .onboarding-shell {
    width: calc(100vw - 24px);
  }
  .onboarding-header {
    padding: 12px 16px;
  }
  .onboarding-body {
    padding: 14px 16px;
  }
  .onboarding-footer {
    padding: 12px 16px calc(12px + env(safe-area-inset-bottom, 0px));
  }
}
@media (min-width: 500px) and (max-height: 460px) {
  .onboarding-header {
    padding: 8px 14px;
  }
  .onboarding-body {
    grid-template-columns: repeat(auto-fit, minmax(190px, 1fr));
    gap: 8px;
    padding: 10px 14px;
  }
  .onboarding-option {
    padding: 10px;
  }
  .onboarding-footer {
    grid-template-columns: repeat(auto-fit, minmax(120px, 1fr));
    gap: 8px;
    padding: 10px 14px calc(10px + env(safe-area-inset-bottom, 0px));
  }
}
</style>
