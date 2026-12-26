<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { CategoryRespData, CategorySubRespData, commands } from '../bindings.ts'
import { useStore } from '../store.ts'
import FavoriteButton from './FavoriteButton.vue'
import JmIcon from './JmIcon.vue'
import { useMessage } from 'naive-ui'
import { getErrorMessage, formatCommandError } from '../utils/errors.ts'
import { onlineCoverProxyUrlFor } from '../utils/imageCache.ts'

const store = useStore()
const message = useMessage()

const coverFailed = ref(false)
const opening = ref(false)
const downloading = ref(false)

const props = defineProps<{
  comicId: number
  comicTitle: string
  comicAuthor: string
  comicCategory: CategoryRespData
  comicCategorySub: CategorySubRespData
  comicFavorite?: boolean
  favoriteEpoch?: number
  comicDownloaded: boolean | null
  downloadedEpoch?: number
}>()

const downloadStatus = computed(() =>
  store.isComicDownloaded(props.comicId, props.comicDownloaded, props.downloadedEpoch),
)
const isDownloaded = computed(() => downloadStatus.value === true)

async function pickComic() {
  if (opening.value) return
  opening.value = true
  try {
    const result = await store.openComic(props.comicId)
    if (result.status === 'error') {
      console.error(result.error)
      message.error(formatCommandError(result.error))
    }
  } catch (error) {
    console.error(error)
    message.error(`打开漫画失败：${getErrorMessage(error)}`)
  } finally {
    opening.value = false
  }
}

async function downloadComic() {
  if (downloading.value || downloadStatus.value !== false) return
  downloading.value = true
  try {
    const result = await commands.downloadComic(props.comicId, null)
    if (result.status === 'error') {
      console.error(result.error)
      message.error(formatCommandError(result.error))
    }
  } catch (error) {
    console.error(error)
    message.error(`创建下载任务失败：${getErrorMessage(error)}`)
  } finally {
    downloading.value = false
  }
}

const categoryLabel = () => props.comicCategorySub.title || props.comicCategory.title || ''
const triedProxyFallback = ref(false)
const coverRetryNonce = ref(0)
const directCoverSrc = computed(() => `https://${store.imageDomain}/media/albums/${props.comicId}_3x4.jpg`)
const proxyCoverSrc = computed(() => onlineCoverProxyUrlFor(props.comicId, coverRetryNonce.value))
const coverSrc = computed(() => {
  if (props.comicId > 0 && (store.shouldProxyOnlineImages || triedProxyFallback.value)) {
    return proxyCoverSrc.value
  }
  return directCoverSrc.value
})

function handleCoverError() {
  if (
    props.comicId > 0 &&
    !store.shouldProxyOnlineImages &&
    !triedProxyFallback.value &&
    typeof window !== 'undefined' &&
    '__TAURI_INTERNALS__' in window
  ) {
    triedProxyFallback.value = true
    return
  }
  coverFailed.value = true
}

watch([directCoverSrc, () => store.shouldProxyOnlineImages], () => {
  coverRetryNonce.value = 0
  triedProxyFallback.value = false
  coverFailed.value = false
})

watch(
  () => store.coverRetryEpoch,
  (epoch) => {
    if (!coverFailed.value && !triedProxyFallback.value) return
    coverRetryNonce.value = epoch
    triedProxyFallback.value = false
    coverFailed.value = false
  },
)
</script>

<template>
  <article class="comic-card">
    <div class="cover-wrap" :aria-busy="opening">
      <button type="button" class="cover-hit" :aria-label="`打开《${comicTitle}》`" @click="pickComic">
        <img
          v-if="!coverFailed"
          class="comic-cover"
          :src="coverSrc"
          :alt="comicTitle"
          loading="lazy"
          referrerpolicy="no-referrer"
          @error="handleCoverError" />
        <span v-else class="cover-fallback"><JmIcon name="image-broken" :size="26" variant="duotone" /></span>
      </button>

      <span v-if="isDownloaded" class="downloaded-mark" title="已入库">
        <JmIcon name="check" :size="13" />
      </span>

      <FavoriteButton
        class="cover-favorite"
        variant="icon"
        :comic-id="comicId"
        :initial-state="comicFavorite"
        :initial-epoch="favoriteEpoch" />
    </div>

    <div class="card-meta">
      <button type="button" class="comic-title" :title="comicTitle" :disabled="opening" @click="pickComic">
        {{ comicTitle }}
      </button>
      <div class="meta-row">
        <button
          v-if="comicAuthor"
          type="button"
          class="author"
          :title="`搜索作者 ${comicAuthor}`"
          @click.stop="store.searchKeyword(comicAuthor)">
          {{ comicAuthor }}
        </button>
        <span v-if="comicAuthor && categoryLabel()" class="dot-sep" aria-hidden="true">·</span>
        <span v-if="categoryLabel()" class="category">{{ categoryLabel() }}</span>
        <button
          type="button"
          class="quick-download"
          :data-downloaded="isDownloaded || undefined"
          :data-downloading="downloading || undefined"
          :disabled="downloading || downloadStatus !== false"
          :title="downloadStatus === null ? '本地下载状态未知' : isDownloaded ? '已入库' : '下载全部章节'"
          :aria-label="
            downloadStatus === null ? '本地下载状态未知' : isDownloaded ? '已入库' : `下载《${comicTitle}》全部章节`
          "
          @click.stop="downloadComic">
          <JmIcon :name="isDownloaded ? 'check' : 'download'" :size="isDownloaded ? 15 : 16" />
        </button>
      </div>
    </div>
  </article>
</template>

<style scoped>
.comic-card {
  display: flex;
  min-width: 0;
  flex-direction: column;
  gap: 7px;
}

.cover-wrap {
  position: relative;
  overflow: hidden;
  aspect-ratio: 3 / 4;
  border-radius: var(--jm-r-md);
  background: var(--jm-sunken);
  box-shadow: var(--jm-shadow-1);
}

.cover-hit {
  display: block;
  width: 100%;
  height: 100%;
  padding: 0;
  border: 0;
  background: transparent;
  cursor: pointer;
}

@supports not (aspect-ratio: 3 / 4) {
  .cover-wrap::before {
    content: '';
    display: block;
    padding-top: 133.3333%;
  }

  .cover-hit {
    position: absolute;
    top: 0;
    right: 0;
    bottom: 0;
    left: 0;
  }
}

.comic-cover {
  width: 100%;
  height: 100%;
  object-fit: cover;
  transition: transform var(--jm-dur-slow) var(--jm-ease-out);
}

.cover-wrap:active .comic-cover {
  transform: scale(0.985);
}

@media (hover: hover) {
  .comic-card:hover .comic-cover {
    transform: scale(1.04);
  }
}

.cover-fallback {
  display: grid;
  width: 100%;
  height: 100%;
  color: var(--jm-text-4);
  place-items: center;
  background: linear-gradient(145deg, #f4f5f8, #eaecf1);
}

/* 已入库：左下角小徽标，不用整块色带遮挡封面 */
.downloaded-mark {
  position: absolute;
  bottom: 6px;
  left: 6px;
  display: grid;
  width: 21px;
  height: 21px;
  color: #fff;
  place-items: center;
  border-radius: var(--jm-r-pill);
  background: var(--jm-accent);
  box-shadow: 0 2px 6px rgba(15, 17, 21, 0.22);
  pointer-events: none;
}

.cover-favorite {
  position: absolute;
  top: 6px;
  right: 6px;
}

.card-meta {
  display: flex;
  min-width: 0;
  flex-direction: column;
  gap: 3px;
  padding: 0 1px;
}

.comic-title {
  display: -webkit-box;
  padding: 0;
  overflow: hidden;
  color: var(--jm-text);
  border: 0;
  background: transparent;
  font-size: 13px;
  font-weight: 600;
  line-height: 1.36;
  text-align: left;
  letter-spacing: -0.005em;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: 2;
  min-height: 2.72em;
  cursor: pointer;
}

.comic-title:active {
  color: var(--jm-brand);
}

.meta-row {
  display: flex;
  min-width: 0;
  align-items: center;
  gap: 4px;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  line-height: 1.3;
}

.author {
  flex: 0 1 auto;
  max-width: 64%;
  padding: 0;
  overflow: hidden;
  color: var(--jm-text-3);
  border: 0;
  background: none;
  font-size: inherit;
  font-weight: 500;
  text-align: left;
  text-overflow: ellipsis;
  white-space: nowrap;
  cursor: pointer;
}

.author:active {
  color: var(--jm-brand);
}

.dot-sep {
  flex: 0 0 auto;
  opacity: 0.6;
}

.category {
  flex: 0 4 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.quick-download {
  display: grid;
  width: 26px;
  height: 26px;
  flex: 0 0 auto;
  margin-left: auto;
  margin-right: -3px;
  padding: 0;
  color: var(--jm-text-3);
  border: 0;
  border-radius: var(--jm-r-sm);
  background: transparent;
  place-items: center;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.quick-download:hover:not(:disabled) {
  color: var(--jm-brand);
  background: var(--jm-brand-soft);
}

.quick-download:active:not(:disabled) {
  transform: scale(0.92);
}

.quick-download:disabled {
  color: var(--jm-text-4);
  cursor: default;
}

.quick-download[data-downloading]:disabled {
  color: var(--jm-accent);
}

.quick-download[data-downloaded]:disabled {
  color: var(--jm-text-4);
  opacity: 0.65;
}
</style>
