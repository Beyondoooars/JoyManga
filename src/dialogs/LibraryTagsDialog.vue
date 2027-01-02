<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { JmButton, JmModal, useDialog, useMessage } from '../ui/index.ts'
import type { Comic, LibraryTag } from '../bindings.ts'
import JmIcon from '../components/JmIcon.vue'
import { useStore } from '../store.ts'
import { useBackHandler } from '../composables/useAndroidBack.ts'
import { useDialogBack } from '../composables/useDialogBack.ts'
import { getErrorMessage } from '../utils/errors.ts'
import {
  getLibraryTagColor,
  LIBRARY_TAG_COLORS,
  libraryTagPillStyle,
  type LibraryTagColorId,
} from '../utils/libraryTags.ts'

const props = defineProps<{
  show: boolean
  mode: 'manage' | 'assign'
  comics: Comic[]
}>()

const emit = defineEmits<{
  'update:show': [show: boolean]
}>()

const store = useStore()
const message = useMessage()
const dialog = useDialog()
const { openDialogWithBack } = useDialogBack()

const activeMode = ref<'manage' | 'assign'>('manage')
const busy = ref(false)

// 新建标签表单
const newTagName = ref('')
const newTagColor = ref<LibraryTagColorId>('pink')

// 编辑已有标签表单
const editingTagId = ref<string | null>(null)
const editingTagName = ref('')
const editingTagColor = ref<LibraryTagColorId>('pink')

// 分配模式：'add' = 对全部目标添加；'remove' = 对全部目标移除；undefined = 保持原样（支持批量三态）
const assignDecisions = ref<Record<string, 'add' | 'remove'>>({})

const comicIds = computed(() => props.comics.map((comic) => comic.id))

const tagUsageCounts = computed(() => {
  const counts = new Map<string, number>()
  for (const tagIds of Object.values(store.comicTagsMap)) {
    for (const id of tagIds) {
      counts.set(id, (counts.get(id) ?? 0) + 1)
    }
  }
  return counts
})

/** 当前目标漫画中持有该标签的数量 */
function initialAssignedCount(tagId: string): number {
  let count = 0
  for (const id of comicIds.value) {
    if (store.comicTagsMap[String(id)]?.includes(tagId)) count++
  }
  return count
}

type TagCheckState = 'all' | 'partial' | 'none'

function tagCheckState(tagId: string): TagCheckState {
  const decision = assignDecisions.value[tagId]
  if (decision === 'add') return 'all'
  if (decision === 'remove') return 'none'
  const total = comicIds.value.length
  if (total === 0) return 'none'
  const count = initialAssignedCount(tagId)
  if (count === 0) return 'none'
  if (count === total) return 'all'
  return 'partial'
}

function toggleAssignTag(tagId: string) {
  const state = tagCheckState(tagId)
  const next = { ...assignDecisions.value }
  if (state === 'all') {
    next[tagId] = 'remove'
  } else {
    next[tagId] = 'add'
  }
  assignDecisions.value = next
}

const hasAssignChanges = computed(() => {
  const total = comicIds.value.length
  if (total === 0) return false
  for (const [tagId, decision] of Object.entries(assignDecisions.value)) {
    const initial = initialAssignedCount(tagId)
    if (decision === 'add' && initial < total) return true
    if (decision === 'remove' && initial > 0) return true
  }
  return false
})

const dialogTitle = computed(() => {
  if (activeMode.value === 'manage') return '管理自定义标签'
  if (props.comics.length === 1) return '编辑漫画标签'
  return `批量编辑标签（${props.comics.length} 本）`
})

watch(
  () => [props.show, props.mode, props.comics] as const,
  ([show, mode]) => {
    if (!show) return
    activeMode.value = mode === 'assign' && props.comics.length > 0 ? 'assign' : 'manage'
    assignDecisions.value = {}
    newTagName.value = ''
    newTagColor.value = 'pink'
    editingTagId.value = null
  },
  { immediate: true },
)

watch(
  () => store.downloadedLibraryResetEpoch,
  () => {
    if (props.show) emit('update:show', false)
  },
)

function closeDialog() {
  if (busy.value) return
  emit('update:show', false)
}

useBackHandler(() => {
  if (!props.show) return false
  if (editingTagId.value !== null) {
    editingTagId.value = null
    return true
  }
  closeDialog()
  return true
}, 60)

async function createTag(autoAssign = false) {
  const name = newTagName.value.trim()
  if (!name) {
    message.warning('请输入标签名称')
    return
  }
  if (busy.value) return
  busy.value = true
  try {
    const beforeIds = new Set(store.libraryTags.map((t) => t.id))
    const snapshot = await store.createLibraryTag(name, newTagColor.value)
    newTagName.value = ''
    if (autoAssign && activeMode.value === 'assign') {
      const created = (snapshot.tags ?? []).find((t) => !beforeIds.has(t.id) || t.name === name)
      if (created) {
        assignDecisions.value = { ...assignDecisions.value, [created.id]: 'add' }
      }
    }
    message.success(`已创建标签「${name}」`)
  } catch (error) {
    message.error(getErrorMessage(error))
  } finally {
    busy.value = false
  }
}

function startEditTag(tag: LibraryTag) {
  editingTagId.value = tag.id
  editingTagName.value = tag.name
  editingTagColor.value = getLibraryTagColor(tag.color).id
}

function cancelEditTag() {
  editingTagId.value = null
}

async function saveEditTag(tagId: string) {
  const name = editingTagName.value.trim()
  if (!name) {
    message.warning('标签名称不能为空')
    return
  }
  if (busy.value) return
  busy.value = true
  try {
    const original = store.libraryTags.find((tag) => tag.id === tagId)?.color
    const color =
      original && getLibraryTagColor(original).id === editingTagColor.value ? original : editingTagColor.value
    await store.updateLibraryTag(tagId, name, color)
    editingTagId.value = null
    message.success('标签已更新')
  } catch (error) {
    message.error(getErrorMessage(error))
  } finally {
    busy.value = false
  }
}

async function confirmDeleteTag(tag: LibraryTag) {
  if (busy.value) return
  const count = tagUsageCounts.value.get(tag.id) ?? 0
  if (count > 0) {
    await openDialogWithBack(dialog, {
      tone: 'error',
      title: `删除标签「${tag.name}」`,
      content: `该标签当前关联了 ${count} 本漫画，删除后将自动移除这些关联（不会影响漫画文件）。`,
      positiveText: '删除',
      negativeText: '取消',
      onPositiveClick: async () => {
        await executeDeleteTag(tag)
      },
    })
    return
  }
  await executeDeleteTag(tag)
}

async function executeDeleteTag(tag: LibraryTag) {
  busy.value = true
  try {
    await store.deleteLibraryTag(tag.id)
    if (editingTagId.value === tag.id) editingTagId.value = null
    if (tag.id in assignDecisions.value) {
      const next = { ...assignDecisions.value }
      delete next[tag.id]
      assignDecisions.value = next
    }
    message.success(`已删除标签「${tag.name}」`)
  } catch (error) {
    message.error(getErrorMessage(error))
  } finally {
    busy.value = false
  }
}

async function saveAssignments() {
  if (busy.value || comicIds.value.length === 0) return
  const addIds: string[] = []
  const removeIds: string[] = []
  const total = comicIds.value.length
  for (const [tagId, decision] of Object.entries(assignDecisions.value)) {
    const initial = initialAssignedCount(tagId)
    if (decision === 'add' && initial < total) addIds.push(tagId)
    else if (decision === 'remove' && initial > 0) removeIds.push(tagId)
  }
  if (addIds.length === 0 && removeIds.length === 0) {
    emit('update:show', false)
    return
  }
  busy.value = true
  try {
    await store.setComicTags(comicIds.value, addIds, removeIds)
    message.success(comicIds.value.length === 1 ? '标签已更新' : `已更新 ${comicIds.value.length} 本漫画的标签`)
    emit('update:show', false)
  } catch (error) {
    message.error(getErrorMessage(error))
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <JmModal :show="show" :mask-closable="!busy" @update:show="(val: boolean) => !val && closeDialog()">
    <div class="tags-modal" role="dialog" aria-modal="true" :aria-label="dialogTitle">
      <header class="tags-head">
        <div class="tags-title-wrap">
          <JmIcon name="tag" :size="18" variant="duotone" class="tags-head-icon" />
          <div class="tags-title-copy">
            <strong>{{ dialogTitle }}</strong>
            <span v-if="activeMode === 'assign' && comics.length === 1" class="jm-truncate">
              {{ comics[0].name }}
            </span>
          </div>
        </div>
        <button type="button" class="tags-close" aria-label="关闭" @click="closeDialog">
          <JmIcon name="close" :size="16" />
        </button>
      </header>

      <!-- 快速新建标签 -->
      <section class="tags-create">
        <div class="create-row">
          <input
            v-model="newTagName"
            class="tag-input"
            type="text"
            maxlength="24"
            placeholder="输入新标签名（如：必看、已完结）"
            aria-label="新标签名称"
            @keydown.enter.prevent="createTag(activeMode === 'assign')" />
          <button
            type="button"
            class="create-btn"
            :disabled="busy || !newTagName.trim()"
            @click="createTag(activeMode === 'assign')">
            <JmIcon name="plus" :size="15" />
            <span>{{ activeMode === 'assign' ? '新建并选' : '添加' }}</span>
          </button>
        </div>
        <div class="color-swatches" role="radiogroup" aria-label="选择标签颜色">
          <button
            v-for="spec in LIBRARY_TAG_COLORS"
            :key="spec.id"
            type="button"
            role="radio"
            class="color-dot"
            :class="{ 'is-selected': newTagColor === spec.id }"
            :style="{ background: spec.dot }"
            :aria-checked="newTagColor === spec.id"
            :aria-label="spec.label"
            :title="spec.label"
            @click="newTagColor = spec.id"></button>
        </div>
      </section>

      <!-- 分配模式：勾选 / 取消勾选 -->
      <section v-if="activeMode === 'assign'" class="tags-body jm-scroll">
        <div v-if="store.libraryTags.length === 0" class="tags-empty">
          <JmIcon name="tag" :size="24" variant="duotone" />
          <span>还没有自定义标签，可在上方直接新建</span>
        </div>
        <div v-else class="assign-grid">
          <button
            v-for="tag in store.libraryTags"
            :key="tag.id"
            type="button"
            class="assign-pill"
            :class="`is-${tagCheckState(tag.id)}`"
            :style="libraryTagPillStyle(tag.color)"
            :aria-pressed="tagCheckState(tag.id) === 'all'"
            @click="toggleAssignTag(tag.id)">
            <span class="pill-dot" aria-hidden="true"></span>
            <span class="pill-name">{{ tag.name }}</span>
            <span v-if="tagCheckState(tag.id) === 'partial'" class="pill-partial">部分</span>
            <JmIcon v-else-if="tagCheckState(tag.id) === 'all'" name="check" :size="13" class="pill-check" />
          </button>
        </div>
      </section>

      <!-- 管理模式：重命名 / 换色 / 删除 -->
      <section v-else class="tags-body jm-scroll">
        <div v-if="store.libraryTags.length === 0" class="tags-empty">
          <JmIcon name="tag" :size="24" variant="duotone" />
          <span>暂无自定义标签，创建一个开始整理书库吧</span>
        </div>
        <div v-else class="manage-list">
          <div v-for="tag in store.libraryTags" :key="tag.id" class="manage-row">
            <template v-if="editingTagId === tag.id">
              <div class="edit-box">
                <input
                  v-model="editingTagName"
                  class="tag-input"
                  type="text"
                  maxlength="24"
                  aria-label="编辑标签名称"
                  @keydown.enter.prevent="saveEditTag(tag.id)" />
                <div class="color-swatches" role="radiogroup" aria-label="修改标签颜色">
                  <button
                    v-for="spec in LIBRARY_TAG_COLORS"
                    :key="spec.id"
                    type="button"
                    role="radio"
                    class="color-dot"
                    :class="{ 'is-selected': editingTagColor === spec.id }"
                    :style="{ background: spec.dot }"
                    :aria-checked="editingTagColor === spec.id"
                    :aria-label="spec.label"
                    @click="editingTagColor = spec.id"></button>
                </div>
                <div class="edit-actions">
                  <button type="button" class="row-text-btn" :disabled="busy" @click="cancelEditTag">取消</button>
                  <button
                    type="button"
                    class="row-text-btn is-primary"
                    :disabled="busy || !editingTagName.trim()"
                    @click="saveEditTag(tag.id)">
                    保存
                  </button>
                </div>
              </div>
            </template>
            <template v-else>
              <span class="manage-pill" :style="libraryTagPillStyle(tag.color)">
                <span class="pill-dot" aria-hidden="true"></span>
                <span class="pill-name">{{ tag.name }}</span>
              </span>
              <span class="manage-count">{{ tagUsageCounts.get(tag.id) ?? 0 }} 本</span>
              <div class="manage-ops">
                <button
                  type="button"
                  class="op-btn"
                  aria-label="编辑标签"
                  title="编辑标签"
                  :disabled="busy"
                  @click="startEditTag(tag)">
                  <JmIcon name="edit" :size="15" />
                </button>
                <button
                  type="button"
                  class="op-btn is-danger"
                  aria-label="删除标签"
                  title="删除标签"
                  :disabled="busy"
                  @click="confirmDeleteTag(tag)">
                  <JmIcon name="trash" :size="15" />
                </button>
              </div>
            </template>
          </div>
        </div>
      </section>

      <footer class="tags-foot">
        <button
          v-if="activeMode === 'assign'"
          type="button"
          class="mode-switch-btn"
          :disabled="busy"
          @click="activeMode = 'manage'">
          <JmIcon name="edit" :size="14" />
          <span>管理标签</span>
        </button>
        <button
          v-else-if="comics.length > 0"
          type="button"
          class="mode-switch-btn"
          :disabled="busy"
          @click="activeMode = 'assign'">
          <JmIcon name="arrow-left" :size="14" />
          <span>返回标记</span>
        </button>
        <div class="foot-right">
          <template v-if="activeMode === 'assign'">
            <JmButton quaternary :disabled="busy" @click="closeDialog">取消</JmButton>
            <JmButton type="primary" :loading="busy" :disabled="busy || !hasAssignChanges" @click="saveAssignments">
              保存
            </JmButton>
          </template>
          <JmButton v-else type="primary" :disabled="busy" @click="closeDialog">完成</JmButton>
        </div>
      </footer>
    </div>
  </JmModal>
</template>

<style scoped>
.tags-modal {
  display: flex;
  width: min(420px, calc(100vw - 28px));
  max-height: min(78vh, 620px);
  max-height: min(78dvh, 620px);
  overflow-y: auto;
  overscroll-behavior: contain;
  flex-direction: column;
  gap: 12px;
  padding: 16px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-xl);
  background: var(--jm-surface);
  box-shadow: var(--jm-shadow-2);
}

.tags-head,
.tags-create,
.tags-foot {
  flex: 0 0 auto;
}

.tags-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
}

.tags-title-wrap {
  display: flex;
  min-width: 0;
  flex: 1;
  align-items: center;
  gap: 9px;
}

.tags-head-icon {
  flex: 0 0 auto;
  color: var(--jm-brand);
}

.tags-title-copy {
  display: flex;
  min-width: 0;
  flex: 1;
  flex-direction: column;
  gap: 2px;
}

.tags-title-copy strong {
  color: var(--jm-text);
  font-size: 16px;
  font-weight: 700;
}

.tags-title-copy span {
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
}

.tags-close {
  display: grid;
  width: 32px;
  height: 32px;
  flex: 0 0 auto;
  padding: 0;
  color: var(--jm-text-3);
  border: 0;
  border-radius: var(--jm-r-pill);
  background: transparent;
  place-items: center;
  cursor: pointer;
}

.tags-close:hover {
  background: var(--jm-sunken);
  color: var(--jm-text);
}

/* 新建区域 */
.tags-create {
  display: flex;
  flex-direction: column;
  gap: 9px;
  padding: 11px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-lg);
  background: var(--jm-bg);
}

.create-row {
  display: flex;
  align-items: center;
  gap: 7px;
}

.tag-input {
  min-width: 0;
  flex: 1;
  height: 36px;
  padding: 0 11px;
  color: var(--jm-text);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-md);
  background: var(--jm-surface);
  font-size: var(--jm-fs-sm);
  outline: none;
  transition:
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    box-shadow var(--jm-dur-fast) var(--jm-ease-out);
}

.tag-input:focus {
  border-color: var(--jm-brand);
  box-shadow: 0 0 0 3px var(--jm-brand-tint);
}

.create-btn {
  display: inline-flex;
  height: 36px;
  flex: 0 0 auto;
  align-items: center;
  gap: 4px;
  padding: 0 12px;
  color: #fff;
  border: 0;
  border-radius: var(--jm-r-md);
  background: var(--jm-brand);
  font-size: var(--jm-fs-xs);
  font-weight: 700;
  white-space: nowrap;
  cursor: pointer;
  transition:
    opacity var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.create-btn:disabled {
  opacity: 0.45;
  cursor: not-allowed;
}

.create-btn:active:not(:disabled) {
  transform: scale(0.96);
}

.color-swatches {
  display: flex;
  align-items: center;
  gap: 9px;
  padding: 2px 2px 0;
}

.color-dot {
  width: 22px;
  height: 22px;
  padding: 0;
  border: 2px solid transparent;
  border-radius: 50%;
  cursor: pointer;
  transition: transform var(--jm-dur-fast) var(--jm-ease-out);
}

.color-dot.is-selected {
  box-shadow:
    0 0 0 2px var(--jm-surface),
    0 0 0 4px var(--jm-text);
  transform: scale(1.06);
}

/* 主列表 */
.tags-body {
  min-height: 80px;
  max-height: 44vh;
  padding-right: 2px;
}

.tags-empty {
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: center;
  gap: 8px;
  padding: 26px 12px;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  text-align: center;
}

.assign-grid {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.pill-name {
  min-width: 0;
  overflow-wrap: anywhere;
}

.assign-pill {
  display: inline-flex;
  max-width: 100%;
  min-height: 34px;
  align-items: center;
  gap: 6px;
  padding: 0 12px;
  color: var(--jm-text-2);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-pill);
  background: var(--jm-surface);
  font-size: var(--jm-fs-sm);
  font-weight: 600;
  cursor: pointer;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.assign-pill:active {
  transform: scale(0.96);
}

.assign-pill.is-all {
  color: var(--tag-text);
  border-color: var(--tag-border);
  background: var(--tag-bg);
}

.assign-pill.is-partial {
  color: var(--tag-text);
  border-style: dashed;
  border-color: var(--tag-border);
  background: var(--tag-bg);
}

.pill-dot {
  width: 8px;
  height: 8px;
  flex: 0 0 auto;
  border-radius: 50%;
  background: var(--tag-dot);
}

.pill-partial {
  padding: 1px 5px;
  border-radius: var(--jm-r-pill);
  background: var(--jm-surface);
  font-size: 10px;
  font-weight: 700;
}

.pill-check {
  color: var(--tag-text);
}

/* 管理列表 */
.manage-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.manage-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 10px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-md);
  background: var(--jm-surface);
}

.manage-pill {
  display: inline-flex;
  min-width: 0;
  align-items: center;
  gap: 6px;
  padding: 3px 10px;
  color: var(--tag-text);
  border: 1px solid var(--tag-border);
  border-radius: var(--jm-r-pill);
  background: var(--tag-bg);
  font-size: var(--jm-fs-xs);
  font-weight: 700;
}

.manage-count {
  white-space: nowrap;
  margin-left: auto;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  font-variant-numeric: tabular-nums;
}

.manage-ops {
  display: flex;
  align-items: center;
  gap: 4px;
}

.op-btn {
  display: grid;
  width: 30px;
  height: 30px;
  padding: 0;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-sm);
  background: transparent;
  place-items: center;
  cursor: pointer;
}

.op-btn:hover {
  background: var(--jm-sunken);
  color: var(--jm-brand);
}

.op-btn.is-danger:hover {
  background: var(--jm-danger-soft);
  color: var(--jm-danger);
}

.edit-box {
  display: flex;
  width: 100%;
  flex-direction: column;
  gap: 8px;
}

.edit-box .tag-input {
  flex: 0 0 36px;
  width: 100%;
}

.edit-actions {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
}

.row-text-btn {
  padding: 4px 10px;
  color: var(--jm-text-2);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-sm);
  background: var(--jm-surface);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  cursor: pointer;
}

.row-text-btn.is-primary {
  color: #fff;
  border-color: var(--jm-brand);
  background: var(--jm-brand);
}

.tags-foot {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding-top: 8px;
  border-top: 1px solid var(--jm-line);
}

.mode-switch-btn {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 6px 10px;
  color: var(--jm-text-2);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-pill);
  background: var(--jm-surface);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  cursor: pointer;
}

.mode-switch-btn:hover {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
}

.foot-right {
  display: flex;
  margin-left: auto;
  align-items: center;
  gap: 8px;
}
@media (max-height: 460px) {
  .tags-modal {
    max-height: calc(100vh - 24px);
    max-height: calc(100dvh - 24px);
    gap: 8px;
    padding: 12px;
  }
  .tags-create {
    gap: 7px;
    padding: 8px;
  }
  .tags-body {
    min-height: 64px;
    max-height: none;
  }
}
</style>
