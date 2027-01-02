<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from 'vue'
import JmIcon from '../components/JmIcon.vue'
import { JmButton, JmInput, JmModal, useMessage } from '../ui/index.ts'
import { commands, type DirectoryEntry } from '../bindings.ts'
import { formatCommandError, getErrorMessage } from '../utils/errors.ts'
import { useBackHandler } from '../composables/useAndroidBack.ts'

/** Android 公共存储根目录，浏览器从这里开始；与后端 BROWSABLE_ROOT（/storage）对应 */
const STORAGE_ROOT = '/storage/emulated/0'

const show = defineModel<boolean>('show', { required: true })
const emit = defineEmits<{ select: [canonicalPath: string] }>()

const message = useMessage()
const currentPath = ref(STORAGE_ROOT)
const entries = ref<DirectoryEntry[]>([])
const loading = ref(false)
const manualPath = ref('')
const folderInputShowing = ref(false)
const folderName = ref('')
const folderCreating = ref(false)
const selecting = ref(false)
let generation = 0
let disposed = false

useBackHandler(() => {
  if (!show.value) return false
  show.value = false
  return true
}, 60)

watch(show, (visible) => {
  if (visible) {
    // 每次打开都回到根目录并清空上次残留的输入/新建状态
    currentPath.value = STORAGE_ROOT
    entries.value = []
    manualPath.value = ''
    folderInputShowing.value = false
    folderName.value = ''
    loading.value = false
    void navigate(STORAGE_ROOT)
  } else {
    // 关闭即作废进行中的请求：组件常驻挂载，不能只靠 onBeforeUnmount
    generation++
    loading.value = false
    selecting.value = false
    folderCreating.value = false
  }
})

onBeforeUnmount(() => {
  disposed = true
  generation++
})

function parentPath(path: string): string {
  const trimmed = path.replace(/\/+$/, '')
  const index = trimmed.lastIndexOf('/')
  return index <= 0 ? '/' : trimmed.slice(0, index)
}

/** 拉取目录列表并进入；失败（不存在/无权限）时停留在原目录 */
async function navigate(path: string): Promise<boolean> {
  const target = path.trim()
  if (!target || loading.value || selecting.value || folderCreating.value || !show.value) return false
  const current = ++generation
  loading.value = true
  try {
    const result = await commands.listDirectoryEntries(target)
    if (disposed || current !== generation || !show.value) return false
    if (result.status === 'error') {
      message.error(formatCommandError(result.error))
      return false
    }
    // 后端已按自然序（natural_cmp）排好，这里保持原顺序；再排一次反而会把 10 排到 2 前面
    entries.value = result.data
    currentPath.value = target
    manualPath.value = ''
    return true
  } catch (error) {
    if (!disposed && current === generation && show.value) message.error(getErrorMessage(error))
    return false
  } finally {
    if (current === generation) loading.value = false
  }
}

/** 校验当前目录可作为书库；后端会创建缺失目录并返回规范路径 */
async function chooseCurrent() {
  if (loading.value || selecting.value || folderCreating.value || !show.value) return
  const current = ++generation
  selecting.value = true
  try {
    const result = await commands.validateDownloadDir(currentPath.value)
    // 弹窗已关闭或已有更新操作就不再弹确认框，否则用户会确认一个已经放弃的选择
    if (disposed || current !== generation || !show.value) return
    if (result.status === 'error') {
      message.error(formatCommandError(result.error))
      return
    }
    emit('select', result.data.canonicalPath)
    show.value = false
  } catch (error) {
    if (!disposed && current === generation && show.value) message.error(getErrorMessage(error))
  } finally {
    if (current === generation) selecting.value = false
  }
}

function toggleFolderInput() {
  if (loading.value || selecting.value || folderCreating.value) return
  folderInputShowing.value = !folderInputShowing.value
  folderName.value = ''
}

/** 在当前目录下新建文件夹：validateDownloadDir 会创建目录，成功后进入 */
async function createFolder() {
  const name = folderName.value.trim()
  if (!name || loading.value || selecting.value || folderCreating.value || !show.value) return
  if (name === '.' || name === '..' || name.includes('/') || name.includes('\\')) {
    message.error('文件夹名称不能为 .、.. 或包含 / 或 \\')
    return
  }
  const current = ++generation
  folderCreating.value = true
  try {
    const target = `${currentPath.value.replace(/\/+$/, '')}/${name}`
    const result = await commands.validateDownloadDir(target)
    if (disposed || current !== generation || !show.value) return
    if (result.status === 'error') {
      message.error(formatCommandError(result.error))
      return
    }
    folderInputShowing.value = false
    folderName.value = ''
    message.success('文件夹已创建')
    folderCreating.value = false
    await navigate(result.data.canonicalPath)
  } catch (error) {
    if (!disposed && current === generation && show.value) message.error(getErrorMessage(error))
  } finally {
    if (current === generation) folderCreating.value = false
  }
}
</script>

<template>
  <JmModal v-model:show="show" :auto-focus="true" :trap-focus="true">
    <div class="storage-shell" role="dialog" aria-modal="true" aria-labelledby="storage-title">
      <header class="storage-header">
        <h2 id="storage-title">选择保存目录</h2>
        <button class="storage-close" type="button" aria-label="关闭目录选择" @click="show = false">
          <JmIcon name="close" :size="18" aria-hidden="true" />
        </button>
      </header>
      <div class="storage-scroll" role="region" aria-label="目录浏览" tabindex="0">
        <div class="storage-toolbar">
          <button
            class="storage-back"
            type="button"
            :disabled="currentPath === STORAGE_ROOT || loading || selecting || folderCreating"
            aria-label="返回上一级目录"
            @click="navigate(parentPath(currentPath))">
            <JmIcon name="arrow-left" :size="18" aria-hidden="true" />
            <span>上一级</span>
          </button>
          <p class="storage-path" aria-label="当前所在目录">{{ currentPath }}</p>
        </div>
        <div class="storage-jump">
          <JmInput
            v-model:value="manualPath"
            aria-label="手动输入目录路径"
            placeholder="输入或粘贴路径"
            :disabled="loading || selecting || folderCreating"
            @keyup.enter="navigate(manualPath)" />
          <JmButton
            secondary
            :disabled="loading || selecting || folderCreating || !manualPath.trim()"
            @click="navigate(manualPath)">
            跳转
          </JmButton>
        </div>
        <ul v-if="entries.length" class="storage-list" aria-label="子目录列表">
          <li v-for="entry in entries" :key="entry.path">
            <button
              type="button"
              class="storage-entry"
              :disabled="loading || selecting || folderCreating"
              :aria-label="`进入文件夹 ${entry.name}`"
              @click="navigate(entry.path)">
              <JmIcon name="folder" :size="20" aria-hidden="true" />
              <span>{{ entry.name }}</span>
            </button>
          </li>
        </ul>
        <p v-else-if="!loading" class="storage-empty">无子文件夹</p>
      </div>
      <footer class="storage-footer">
        <div v-if="folderInputShowing" class="storage-create">
          <JmInput
            v-model:value="folderName"
            aria-label="新文件夹名称"
            placeholder="输入文件夹名称"
            :disabled="loading || selecting || folderCreating"
            @keyup.enter="createFolder" />
          <JmButton
            secondary
            :loading="folderCreating"
            :disabled="loading || selecting || !folderName.trim()"
            @click="createFolder">
            创建
          </JmButton>
          <JmButton quaternary :disabled="loading || selecting || folderCreating" @click="toggleFolderInput">
            取消
          </JmButton>
        </div>
        <div class="storage-actions">
          <JmButton secondary :disabled="loading || selecting || folderCreating" @click="toggleFolderInput">
            <template #icon><JmIcon name="folder-plus" :size="16" aria-hidden="true" /></template>
            新建文件夹
          </JmButton>
          <JmButton type="primary" :loading="selecting" :disabled="loading || folderCreating" @click="chooseCurrent">
            选择此目录
          </JmButton>
        </div>
      </footer>
    </div>
  </JmModal>
</template>

<style scoped>
.storage-shell {
  width: min(560px, calc(100vw - 28px));
  height: min(640px, calc(100vh - 40px));
  height: min(640px, calc(100dvh - 40px));
  min-height: 0;
  display: flex;
  flex-direction: column;
  overflow: hidden;
  color: var(--jm-text);
  background: var(--jm-surface);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-xl);
  box-shadow: var(--jm-shadow-modal);
}
.storage-header {
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 14px 18px;
  border-bottom: 1px solid var(--jm-line);
}
.storage-header h2 {
  margin: 0;
  font-size: var(--jm-fs-title);
  font-weight: 700;
}
.storage-close {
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
.storage-close:hover {
  background: var(--jm-brand-soft);
  color: var(--jm-brand);
}
.storage-close:active {
  transform: scale(0.93);
}
.storage-close:focus-visible {
  outline: 2px solid var(--jm-brand);
  outline-offset: -2px;
}
.storage-scroll {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  touch-action: pan-y;
  padding: 16px 18px;
}
.storage-toolbar {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 12px;
}
.storage-back {
  display: flex;
  align-items: center;
  gap: 6px;
  flex: 0 0 auto;
  min-height: 40px;
  padding: 0 14px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-sm);
  background: transparent;
  color: var(--jm-text);
  cursor: pointer;
  font-size: var(--jm-fs-body);
  font-weight: 600;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}
.storage-back:disabled {
  color: var(--jm-text-3);
  opacity: 0.5;
  cursor: default;
}
.storage-back:not(:disabled):hover {
  background: var(--jm-sunken);
  border-color: var(--jm-line-strong);
}
.storage-back:not(:disabled):active {
  transform: scale(0.97);
}
.storage-back:focus-visible {
  outline: 2px solid var(--jm-brand);
  outline-offset: -2px;
}
.storage-path {
  flex: 1 1 auto;
  min-width: 0;
  margin: 0;
  color: var(--jm-text-2);
  font-family: var(--jm-font-mono);
  font-size: var(--jm-fs-sm);
  line-height: 1.5;
  overflow-wrap: anywhere;
}
.storage-jump {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  gap: 8px;
  margin-bottom: 16px;
}
.storage-jump :deep(.jm-ui-input) {
  min-height: 42px;
}
.storage-list {
  display: grid;
  gap: 2px;
  margin: 0;
  padding: 0;
  list-style: none;
}
.storage-entry {
  display: flex;
  align-items: center;
  gap: 10px;
  width: 100%;
  min-height: 48px;
  padding: 0 12px;
  border: 0;
  border-radius: var(--jm-r-sm);
  background: transparent;
  color: var(--jm-text);
  cursor: pointer;
  font-size: var(--jm-fs-body);
  text-align: left;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}
.storage-entry span {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.storage-entry svg {
  flex: 0 0 auto;
  color: var(--jm-brand);
}
.storage-entry:not(:disabled):hover {
  background: var(--jm-sunken);
}
.storage-entry:not(:disabled):active {
  background: var(--jm-brand-soft);
  transform: scale(0.99);
}
.storage-entry:disabled {
  cursor: default;
}
.storage-entry:focus-visible {
  outline: 2px solid var(--jm-brand);
  outline-offset: -2px;
}
.storage-empty {
  margin: 8px 0;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-body);
}
.storage-footer {
  flex: 0 0 auto;
  display: grid;
  gap: 12px;
  padding: 14px 18px;
  border-top: 1px solid var(--jm-line);
  background: var(--jm-surface);
}
.storage-create {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto auto;
  gap: 8px;
}
.storage-create :deep(.jm-ui-input) {
  min-height: 42px;
}
.storage-actions {
  display: flex;
  flex-wrap: wrap;
  justify-content: space-between;
  gap: 12px;
}
.storage-actions :deep(.jm-ui-btn) {
  min-height: 42px;
}
@media (pointer: coarse) {
  .storage-close {
    width: 42px;
    height: 42px;
  }
}
@media (max-width: 600px) {
  .storage-shell {
    width: calc(100vw - 20px);
    height: min(640px, calc(100vh - 32px));
    height: min(640px, calc(100dvh - 32px));
  }
  .storage-header {
    padding: 12px 16px;
  }
  .storage-scroll {
    padding: 12px 16px;
  }
  .storage-footer {
    padding: 12px 16px calc(12px + env(safe-area-inset-bottom, 0px));
  }
  .storage-actions {
    display: grid;
    grid-template-columns: 1fr 1fr;
  }
  .storage-actions :deep(.jm-ui-btn),
  .storage-back {
    min-height: 44px;
  }
  .storage-create :deep(.jm-ui-input),
  .storage-jump :deep(.jm-ui-input) {
    min-height: 44px;
  }
}
</style>
