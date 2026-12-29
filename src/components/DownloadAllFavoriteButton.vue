<script setup lang="ts">
import { onMounted, onUnmounted, ref } from 'vue'
import { commands, type DownloadAllFavoritesEvent, events } from '../bindings.ts'
import { type MessageReactive, useMessage } from 'naive-ui'
import { getErrorMessage, formatCommandError } from '../utils/errors.ts'
import JmIcon from './JmIcon.vue'
import { useStore } from '../store.ts'

const props = withDefaults(defineProps<{ folderId?: number }>(), { folderId: 0 })

const running = ref(false)
let eventUnlisten: (() => void) | undefined
let disposed = false

type ProgressData = Extract<DownloadAllFavoritesEvent, { event: 'StartCreateDownloadTasks' }>['data'] & {
  progressMessage: MessageReactive
}

const message = useMessage()
const store = useStore()

const progresses = ref<Map<number, ProgressData>>(new Map())
let prepareMessage: MessageReactive | undefined
const dismissTimers = new Set<ReturnType<typeof setTimeout>>()

function scheduleDismiss(fn: () => void, delayMs = 3000) {
  const timer = setTimeout(() => {
    dismissTimers.delete(timer)
    if (!disposed) fn()
  }, delayMs)
  dismissTimers.add(timer)
}

onMounted(async () => {
  const unlisten = await events.downloadAllFavoritesEvent.listen(({ payload }) => {
    const eventEpoch = payload.data?.sessionEpoch
    if (eventEpoch !== undefined && eventEpoch !== null && eventEpoch !== store.sessionEpoch) {
      return
    }
    if (payload.event === 'GetFavoritesStart') {
      prepareMessage?.destroy()
      prepareMessage = message.loading('正在获取收藏夹', { duration: 0 })
    } else if (payload.event === 'GetComicsProgress' && prepareMessage !== undefined) {
      const { current, total } = payload.data
      prepareMessage.content = `正在获取收藏夹中的漫画(${current}/${total})`
    } else if (payload.event === 'StartCreateDownloadTasks') {
      const { comicId, comicTitle, current, total } = payload.data
      progresses.value.get(comicId)?.progressMessage.destroy()
      progresses.value.set(comicId, {
        comicId,
        comicTitle,
        current,
        total,
        progressMessage: message.loading(
          () => {
            const progressData = progresses.value.get(comicId)
            if (progressData === undefined) return ''
            return `${progressData.comicTitle} 正在创建下载任务(${progressData.current}/${progressData.total})`
          },
          { duration: 0 },
        ),
      })
    } else if (payload.event === 'CreatingDownloadTask') {
      const { comicId, current } = payload.data
      const progressData = progresses.value.get(comicId)
      if (progressData) {
        progressData.current = current
      }
    } else if (payload.event === 'EndCreateDownloadTasks') {
      const { comicId } = payload.data
      const progressData = progresses.value.get(comicId)
      if (progressData) {
        const msg = progressData.progressMessage
        msg.type = 'success'
        msg.content = `${progressData.comicTitle} 创建下载任务完成(${progressData.current}/${progressData.total})`
        scheduleDismiss(() => {
          msg.destroy()
          if (progresses.value.get(comicId) === progressData) {
            progresses.value.delete(comicId)
          }
        })
      }
    } else if (payload.event === 'GetComicsEnd' && prepareMessage !== undefined) {
      const msg = prepareMessage
      msg.type = 'success'
      msg.content = '已获取收藏夹全部漫画'
      scheduleDismiss(() => {
        msg.destroy()
        if (prepareMessage === msg) prepareMessage = undefined
      })
    }
  })
  if (disposed) unlisten()
  else eventUnlisten = unlisten
})

onUnmounted(() => {
  disposed = true
  eventUnlisten?.()
  for (const timer of dismissTimers) clearTimeout(timer)
  dismissTimers.clear()
  prepareMessage?.destroy()
  progresses.value.forEach((progress) => progress.progressMessage.destroy())
})

function clearProgressMessages() {
  prepareMessage?.destroy()
  prepareMessage = undefined
  progresses.value.forEach((progress) => progress.progressMessage.destroy())
  progresses.value.clear()
}

async function run() {
  if (running.value) return

  const runEpoch = store.sessionEpoch
  running.value = true
  try {
    const result = await commands.downloadAllFavorites(props.folderId, runEpoch)
    if (disposed || runEpoch !== store.sessionEpoch) {
      clearProgressMessages()
      return
    }
    if (result.status === 'error') {
      console.error(result.error)
      message.error(formatCommandError(result.error))
      clearProgressMessages()
    }
  } catch (error) {
    if (disposed || runEpoch !== store.sessionEpoch) {
      clearProgressMessages()
      return
    }
    console.error(error)
    message.error(`下载收藏夹失败：${getErrorMessage(error)}`)
    clearProgressMessages()
  } finally {
    running.value = false
  }
}
</script>

<template>
  <button
    type="button"
    class="download-all"
    :disabled="running"
    :title="folderId === 0 ? '把全部收藏加入下载队列' : '把当前收藏夹加入下载队列'"
    @click="run">
    <JmIcon name="download" :size="16" :class="{ 'jm-spin': running }" />
    <span>{{ folderId === 0 ? '全部下载' : '下载本夹' }}</span>
  </button>
</template>

<style scoped>
.download-all {
  display: inline-flex;
  height: 32px;
  flex: 0 0 auto;
  align-items: center;
  gap: 4px;
  padding: 0 11px;
  color: var(--jm-accent-deep);
  border: 1px solid var(--jm-accent-border);
  border-radius: var(--jm-r-pill);
  background: var(--jm-accent-soft);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  white-space: nowrap;
  cursor: pointer;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.download-all:hover:not(:disabled) {
  background: rgba(0, 174, 236, 0.16);
}

.download-all:active:not(:disabled) {
  transform: scale(0.96);
}

.download-all:disabled {
  opacity: 0.55;
  cursor: wait;
}
</style>
