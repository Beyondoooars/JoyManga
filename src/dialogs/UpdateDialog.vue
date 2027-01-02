<script setup lang="ts">
import { computed, onUnmounted, watch } from 'vue'
import { JmButton, JmModal } from '../ui/index.ts'
import JmIcon from '../components/JmIcon.vue'
import { useAppUpdate } from '../composables/useAppUpdate.ts'
import { isAndroid } from '../composables/useIsMobile.ts'
import { registerBackHandler } from '../composables/useAndroidBack.ts'

const { showUpdateDialog, currentVersion, latestVersion, releaseNotes, downloadUpdate, ignoreCurrentUpdate } =
  useAppUpdate()

// Release 正文由 scripts/release-notes.mjs 生成，包含分类更新简介与「### 提交记录」哈希明细。
// 手机端弹窗仅展示分类更新简介，过滤面向仓库溯源的提交记录段、Full Changelog 与旧版固定套话。
const notes = computed(() => {
  const rawLines = releaseNotes.value.split('\n').map((line) => line.trim())
  const commitHeadingIndex = rawLines.findIndex((line) => /^#{1,6}\s*提交记录\s*$/.test(line))
  const summaryLines = commitHeadingIndex >= 0 ? rawLines.slice(0, commitHeadingIndex) : rawLines
  return summaryLines
    .filter((line) => !/^自动编译并校验签名的 Android 安装包已就绪。?$/.test(line))
    .filter((line) => !/^(\*\*)?Full Changelog(\*\*)?:/.test(line))
    .filter((line, index) => !(index === 0 && /^#{1,6}\s*JoyManga\s+v/i.test(line)))
    .map((line) =>
      line
        .replace(/^#{1,6}\s*/, '')
        .replace(/^\*\s+/, '· ')
        .replace(/\s+by\s+@\S+(\s+in\s+\S+)?$/i, '')
        .replace(/\*\*/g, ''),
    )
    .join('\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim()
})

let unregisterBack: (() => void) | undefined

watch(
  showUpdateDialog,
  (open) => {
    unregisterBack?.()
    unregisterBack = undefined
    if (open) {
      unregisterBack = registerBackHandler(() => {
        if (!showUpdateDialog.value) return false
        showUpdateDialog.value = false
        return true
      }, 110)
    }
  },
  { immediate: true },
)

onUnmounted(() => {
  unregisterBack?.()
  unregisterBack = undefined
})
</script>

<template>
  <JmModal v-model:show="showUpdateDialog" :mask-closable="false">
    <div class="update-shell" role="dialog" aria-modal="true" aria-labelledby="update-title">
      <!-- 标题栏：新版本号直接给出，不再单独做版本对照卡片 -->
      <header class="update-header">
        <h2 id="update-title">发现新版本</h2>
        <span class="update-version">v{{ latestVersion }}</span>
        <span v-if="currentVersion" class="update-current">当前 v{{ currentVersion }}</span>
        <button type="button" class="update-close" aria-label="关闭" @click="showUpdateDialog = false">
          <JmIcon name="close" :size="18" aria-hidden="true" />
        </button>
      </header>

      <!-- 更新日志：弹窗的主体内容 -->
      <div class="update-notes">{{ notes || '本次更新没有附带说明。' }}</div>

      <!-- 操作区：一个主按钮 + 跳过；关闭即稍后提醒，不再重复一个链接 -->
      <footer class="update-footer">
        <JmButton type="primary" block class="update-action" @click="downloadUpdate">
          <template #icon>
            <JmIcon name="download" :size="16" aria-hidden="true" />
          </template>
          {{ isAndroid ? '浏览器下载更新' : '下载新版本' }}
        </JmButton>
        <button type="button" class="update-skip" @click="ignoreCurrentUpdate">跳过此版本</button>
      </footer>
    </div>
  </JmModal>
</template>

<style scoped>
.update-shell {
  display: flex;
  max-height: min(560px, calc(100vh - 48px));
  max-height: min(560px, calc(100dvh - 48px));
  width: min(440px, calc(100vw - 28px));
  flex-direction: column;
  overflow-y: auto;
  color: var(--jm-text);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-xl);
  background: var(--jm-surface);
  box-shadow: var(--jm-shadow-modal);
}

.update-header {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  gap: 8px;
  padding: 14px 16px;
  border-bottom: 1px solid var(--jm-line);
}

.update-header h2 {
  flex-shrink: 0;
  margin: 0;
  color: var(--jm-text);
  font-size: var(--jm-fs-title);
  font-weight: 700;
}

.update-version {
  flex-shrink: 0;
  padding: 2px 8px;
  color: var(--jm-brand-text-deep);
  border: 1px solid var(--jm-brand-tint);
  border-radius: var(--jm-r-pill);
  background: var(--jm-brand-soft);
  font-size: var(--jm-fs-xs);
  font-weight: 700;
  font-variant-numeric: tabular-nums;
}

.update-current {
  overflow: hidden;
  min-width: 0;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  font-variant-numeric: tabular-nums;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.update-close {
  display: grid;
  width: 36px;
  height: 36px;
  flex: 0 0 auto;
  margin-left: auto;
  place-items: center;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-sm);
  background: transparent;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.update-close:hover {
  color: var(--jm-brand);
  background: var(--jm-brand-soft);
}

.update-close:active {
  transform: scale(0.93);
}

.update-close:focus-visible {
  outline: 2px solid var(--jm-brand);
  outline-offset: -2px;
}

.update-notes {
  flex: 1 1 auto;
  min-height: 96px;
  max-height: 300px;
  overflow-y: auto;
  overscroll-behavior: contain;
  padding: 14px 16px;
  color: var(--jm-text-2);
  font-size: var(--jm-fs-sm);
  line-height: 1.7;
  white-space: pre-wrap;
  overflow-wrap: anywhere;
}

.update-footer {
  display: flex;
  flex: 0 0 auto;
  flex-direction: column;
  gap: 8px;
  padding: 12px 16px calc(12px + env(safe-area-inset-bottom, 0px));
  border-top: 1px solid var(--jm-line);
}

.update-action {
  font-weight: 700;
}

.update-skip {
  align-self: center;
  min-height: 34px;
  padding: 4px 12px;
  color: var(--jm-text-3);
  border: 0;
  border-radius: var(--jm-r-sm);
  background: transparent;
  font-size: var(--jm-fs-xs);
  font-weight: 500;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.update-skip:hover {
  color: var(--jm-text-2);
}

.update-skip:active {
  transform: scale(0.96);
}

@media (max-height: 360px) {
  .update-shell {
    max-height: calc(100vh - 24px);
    max-height: calc(100dvh - 24px);
  }
  .update-notes {
    min-height: 64px;
  }
}

@media (pointer: coarse) {
  .update-close {
    width: 42px;
    height: 42px;
  }
}
</style>
