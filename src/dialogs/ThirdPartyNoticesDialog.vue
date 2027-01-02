<script setup lang="ts">
import JmIcon from '../components/JmIcon.vue'
import { JmModal } from '../ui/index.ts'
import { useBackHandler } from '../composables/useAndroidBack.ts'
// 许可全文随应用打包，保证离线也能查看；仓库内同一份文件见 third_party/
import converterLicense from '../../third_party/opencc-fmmseg-LICENSE.txt?raw'
import apacheLicense from '../../third_party/opencc-dictionaries-LICENSE.txt?raw'
import iconLicense from '../../third_party/iconmcp-LICENSE.txt?raw'
import fontLicense from '../../third_party/google-sans-OFL.txt?raw'

const show = defineModel<boolean>('show', { required: true })

/** 将 80 列硬回车的纯英文许可段落归并为自然流式段落（保留空行分段、缩进条款与标题），避免手机窄屏参差断行。 */
function reflowLicenseParagraphs(raw: string): string {
  return raw
    .replace(/\r\n/g, '\n')
    .split(/\n{2,}/)
    .map((block) => {
      const lines = block.split('\n')
      if (lines.length <= 1) return block
      const hasIndentedOrList = lines.some((l) => /^\s{2,}|^\s*[-*•\d]+[.)]\s/.test(l))
      if (hasIndentedOrList) return block
      return lines
        .map((l) => l.trim())
        .filter(Boolean)
        .join(' ')
    })
    .join('\n\n')
}

const attribution = `JoyManga 以 MIT License 开源。

本应用包含以下第三方组件与字体/图形资产：

opencc-fmmseg 0.13.0（搜索关键词简繁转换）
Copyright (c) 2025 Laisuk Lai
MIT License

OpenCC 词典（由 opencc-fmmseg 内嵌）
Copyright © OpenCC contributors
Apache License 2.0

IconMCP 图标（界面描边、双色与实心图标）
Copyright (c) 2026 UI8
MIT License

Google Sans Variable Font（西文与数字界面字体子集）
Copyright Google LLC / Google Fonts contributors
SIL Open Font License, Version 1.1

────────────────────────────────────────

${reflowLicenseParagraphs(converterLicense)}

────────────────────────────────────────

${reflowLicenseParagraphs(apacheLicense)}

────────────────────────────────────────

${reflowLicenseParagraphs(iconLicense)}

────────────────────────────────────────

${reflowLicenseParagraphs(fontLicense)}`

useBackHandler(() => {
  if (!show.value) return false
  show.value = false
  return true
}, 60)
</script>

<template>
  <JmModal v-model:show="show" :auto-focus="true" :trap-focus="true">
    <div class="notices-shell" role="dialog" aria-modal="true" aria-labelledby="notices-title">
      <header class="notices-header">
        <h2 id="notices-title">开源许可</h2>
        <button type="button" class="notices-close" aria-label="关闭开源许可" @click="show = false">
          <JmIcon name="close" :size="18" aria-hidden="true" />
        </button>
      </header>
      <pre class="notices-body" tabindex="0">{{ attribution }}</pre>
    </div>
  </JmModal>
</template>

<style scoped>
.notices-shell {
  display: flex;
  width: min(calc(100vw - 28px), 620px);
  max-height: 84vh;
  max-height: 84dvh;
  flex-direction: column;
  overflow: hidden;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-xl);
  background: var(--jm-surface);
  box-shadow: var(--jm-shadow-modal);
}

.notices-header {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  justify-content: space-between;
  padding: 14px 16px;
  border-bottom: 1px solid var(--jm-line);
}

.notices-header h2 {
  margin: 0;
  color: var(--jm-text);
  font-size: var(--jm-fs-title);
  font-weight: 700;
}

.notices-close {
  display: grid;
  width: 36px;
  height: 36px;
  padding: 0;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-sm);
  background: transparent;
  cursor: pointer;
  place-items: center;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.notices-close:hover {
  color: var(--jm-brand);
  background: var(--jm-brand-soft);
}

.notices-close:active {
  transform: scale(0.93);
}

.notices-body {
  margin: 0;
  padding: 14px 16px 18px;
  overflow: auto;
  color: var(--jm-text-2);
  font-family: var(--jm-font-mono);
  font-size: var(--jm-fs-xs);
  line-height: 1.55;
  overflow-wrap: anywhere;
  white-space: pre-wrap;
}
</style>
