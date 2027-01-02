<script setup lang="ts">
import { computed, nextTick, onActivated, onBeforeUnmount, onDeactivated, onMounted, ref, watch } from 'vue'
import JmIcon from '../../components/JmIcon.vue'
import { JmAlert, JmButton, JmInput, JmInputNumber, JmSelect, JmSwitch, useMessage } from '../../ui/index.ts'
import {
  commands,
  type ApiDomainMode,
  type ImageDomainPreset,
  type ImageSpeedReport,
  type NetworkCheckReport,
  type NetworkProbe,
  type ProxyMode,
} from '../../bindings.ts'
import { useStore } from '../../store.ts'
import { watchNetworkVpn } from '../../utils/androidStorage.ts'
import { getErrorMessage } from '../../utils/errors.ts'
import {
  parseProxyHostDraft,
  sanitizeDomainInput,
  validateDomainDraft,
  validateProxyHostDraft,
} from '../../utils/networkDraft.ts'

const props = withDefaults(
  defineProps<{
    panelActive?: boolean
  }>(),
  { panelActive: true },
)

const domainStatus = ref<NetworkProbe>()

const store = useStore()
const message = useMessage()

const imagePresets = ref<ImageDomainPreset[]>([])
const refreshingDomains = ref(false)
const checking = ref(false)
const speedTesting = ref(false)
const applyingFastest = ref(false)
const speedReport = ref<ImageSpeedReport>()
const speedError = ref('')
const checkResult = ref<NetworkCheckReport>()
const networkError = ref('')

// 草稿态输入：编辑期间不直接写入 store.config，彻底避免 400ms 自动保存校验失败强行回滚吃字
const draftCustomApiDomain = ref('')
const customApiDomainError = ref('')
const draftCustomImageDomain = ref('')
const customImageDomainError = ref('')
const draftProxyHost = ref('')
const proxyHostError = ref('')
const draftProxyPort = ref<number | null>(7890)

function syncDraftsFromConfig() {
  const cfg = store.config
  if (!cfg) return
  draftCustomApiDomain.value = cfg.customApiDomain ?? ''
  customApiDomainError.value = ''
  draftCustomImageDomain.value = cfg.customImageDomain ?? ''
  customImageDomainError.value = ''
  draftProxyHost.value = cfg.proxyHost ?? '127.0.0.1'
  proxyHostError.value = ''
  draftProxyPort.value = cfg.proxyPort ?? 7890
}

watch(
  () => [
    store.config?.customApiDomain,
    store.config?.customImageDomain,
    store.config?.proxyHost,
    store.config?.proxyPort,
  ],
  () => {
    const cfg = store.config
    if (!cfg) return
    if (!customApiDomainError.value) draftCustomApiDomain.value = cfg.customApiDomain ?? ''
    if (!customImageDomainError.value) draftCustomImageDomain.value = cfg.customImageDomain ?? ''
    if (!proxyHostError.value) draftProxyHost.value = cfg.proxyHost ?? '127.0.0.1'
    if (draftProxyPort.value !== null) draftProxyPort.value = cfg.proxyPort ?? 7890
  },
  { immediate: true },
)

watch(
  () => store.configResetEpoch,
  () => {
    syncDraftsFromConfig()
    checkResult.value = undefined
    speedReport.value = undefined
    speedError.value = ''
    networkError.value = ''
  },
)

function commitCustomApiDomain(): boolean {
  if (!store.config) return false
  const cleaned = sanitizeDomainInput(draftCustomApiDomain.value)
  draftCustomApiDomain.value = cleaned
  const err = validateDomainDraft(cleaned)
  customApiDomainError.value = err ?? ''
  if (err) return false
  if (store.config.customApiDomain !== cleaned) store.config.customApiDomain = cleaned
  return true
}

function commitCustomImageDomain(): boolean {
  if (!store.config) return false
  const cleaned = sanitizeDomainInput(draftCustomImageDomain.value)
  draftCustomImageDomain.value = cleaned
  const err = validateDomainDraft(cleaned)
  customImageDomainError.value = err ?? ''
  if (err) return false
  if (store.config.customImageDomain !== cleaned) store.config.customImageDomain = cleaned
  return true
}

function commitProxyHost(): boolean {
  if (!store.config) return false
  const currentPort = draftProxyPort.value ?? store.config.proxyPort ?? 7890
  const parsed = parseProxyHostDraft(draftProxyHost.value, currentPort)
  draftProxyHost.value = parsed.host
  const err = validateProxyHostDraft(parsed.host)
  proxyHostError.value = err ?? ''
  if (err) return false
  if (store.config.proxyHost !== parsed.host) store.config.proxyHost = parsed.host
  if (parsed.port !== store.config.proxyPort) {
    draftProxyPort.value = parsed.port
    store.config.proxyPort = parsed.port
  }
  return true
}

function onProxyPortUpdate(value: number | null) {
  if (!store.config) return
  if (value === null || !Number.isFinite(value)) {
    // 允许用户先删空数字框再敲新端口，失焦时再兜底恢复，不在敲字中途跳回 7890
    draftProxyPort.value = null
    return
  }
  const clamped = Math.min(65535, Math.max(1, Math.round(value)))
  draftProxyPort.value = clamped
  if (store.config.proxyPort !== clamped) store.config.proxyPort = clamped
}

function commitProxyPort() {
  if (!store.config) return
  if (draftProxyPort.value === null || !Number.isFinite(draftProxyPort.value)) {
    draftProxyPort.value = store.config.proxyPort || 7890
    return
  }
  const clamped = Math.min(65535, Math.max(1, Math.round(draftProxyPort.value)))
  draftProxyPort.value = clamped
  if (store.config.proxyPort !== undefined && store.config.proxyPort !== clamped) {
    store.config.proxyPort = clamped
  }
}

/** 测速与诊断前先归并当前打开的自定义草稿；存在未修正错误时直接提示，避免拿旧配置测速误导用户 */
function flushPendingNetworkDrafts(): boolean {
  const cfg = store.config
  if (!cfg) return false
  if (cfg.apiDomainMode === 'Custom' && !commitCustomApiDomain()) {
    message.warning(customApiDomainError.value)
    return false
  }
  if (cfg.imageDomainMode === 'Custom' && !commitCustomImageDomain()) {
    message.warning(customImageDomainError.value)
    return false
  }
  if ((cfg.proxyMode === 'Custom' || cfg.proxyMode === 'Socks5') && !commitProxyHost()) {
    message.warning(proxyHostError.value)
    return false
  }
  if (cfg.proxyMode === 'Custom' || cfg.proxyMode === 'Socks5') {
    commitProxyPort()
  }
  return true
}

/** 离开网络二级面板或切到系统后台时静默归并合法的未失焦草稿，防止用户切去代理 App 看端口时丢失已填输入。 */
function flushCleanDraftsOnLeave() {
  const cfg = store.config
  if (!cfg) return
  if (cfg.apiDomainMode === 'Custom') {
    const cleaned = sanitizeDomainInput(draftCustomApiDomain.value)
    if (!validateDomainDraft(cleaned)) {
      draftCustomApiDomain.value = cleaned
      customApiDomainError.value = ''
      if (cfg.customApiDomain !== cleaned) cfg.customApiDomain = cleaned
    }
  }
  if (cfg.imageDomainMode === 'Custom') {
    const cleaned = sanitizeDomainInput(draftCustomImageDomain.value)
    if (!validateDomainDraft(cleaned)) {
      draftCustomImageDomain.value = cleaned
      customImageDomainError.value = ''
      if (cfg.customImageDomain !== cleaned) cfg.customImageDomain = cleaned
    }
  }
  if (cfg.proxyMode === 'Custom' || cfg.proxyMode === 'Socks5') {
    const currentPort = draftProxyPort.value ?? cfg.proxyPort ?? 7890
    const parsed = parseProxyHostDraft(draftProxyHost.value, currentPort)
    if (!validateProxyHostDraft(parsed.host)) {
      draftProxyHost.value = parsed.host
      proxyHostError.value = ''
      if (cfg.proxyHost !== parsed.host) cfg.proxyHost = parsed.host
      if (parsed.port !== cfg.proxyPort) {
        draftProxyPort.value = parsed.port
        cfg.proxyPort = parsed.port
      }
    }
    commitProxyPort()
  }
}

defineExpose({
  flushCleanDraftsOnLeave,
})

const SPEED_TEST_TIMEOUT_MS = 150_000
let checkGeneration = 0
let speedGeneration = 0
let activeSpeedRunId = 0
let speedTimeoutTimer: ReturnType<typeof setTimeout> | undefined
let disposed = false
const parentKeepAliveActive = ref(true)
const isPanelEffectiveActive = computed(() => props.panelActive && parentKeepAliveActive.value)
let stopVpnWatch: (() => void) | undefined
let lastVpnActive: boolean | undefined
let lastNetworkPathKey: string | null | undefined

function clearSpeedTimeout() {
  if (speedTimeoutTimer !== undefined) {
    clearTimeout(speedTimeoutTimer)
    speedTimeoutTimer = undefined
  }
}

function armSpeedTimeout(runId: number, current: number) {
  clearSpeedTimeout()
  speedTimeoutTimer = setTimeout(() => {
    speedTimeoutTimer = undefined
    if (activeSpeedRunId !== runId) return
    cancelRunningSpeedTest()
    activeSpeedRunId++
    speedTesting.value = false
    if (!disposed && current === speedGeneration) {
      speedError.value = '测速超时，请稍后重试'
    }
  }, SPEED_TEST_TIMEOUT_MS)
}

function handleVisibilityHidden() {
  if (typeof document !== 'undefined' && document.visibilityState === 'hidden' && isPanelEffectiveActive.value) {
    flushCleanDraftsOnLeave()
  }
}

function deactivatePanelRuntime() {
  stopVpnWatch?.()
  stopVpnWatch = undefined
  cancelRunningSpeedTest()
  clearSpeedTimeout()
  activeSpeedRunId++
  checkGeneration++
  speedGeneration++
  checking.value = false
  speedTesting.value = false
}

function activatePanelRuntime() {
  if (disposed || !isPanelEffectiveActive.value) return
  if (
    !customApiDomainError.value &&
    !customImageDomainError.value &&
    !proxyHostError.value &&
    draftProxyPort.value !== null
  ) {
    syncDraftsFromConfig()
  }
  subscribeVpnWatch()
  void refreshDomainStatus()
}

watch(isPanelEffectiveActive, (active) => {
  if (active) activatePanelRuntime()
  else deactivatePanelRuntime()
})

onBeforeUnmount(() => {
  disposed = true
  if (typeof document !== 'undefined') {
    document.removeEventListener('visibilitychange', handleVisibilityHidden)
  }
  deactivatePanelRuntime()
})

onDeactivated(() => {
  parentKeepAliveActive.value = false
})

onActivated(() => {
  parentKeepAliveActive.value = true
})

onMounted(() => {
  if (typeof document !== 'undefined') {
    document.addEventListener('visibilitychange', handleVisibilityHidden)
  }
  if (isPanelEffectiveActive.value) {
    activatePanelRuntime()
  }
})

void commands
  .getImageDomainPresets()
  .then((value) => {
    if (!disposed) imagePresets.value = value
  })
  .catch((error) => {
    console.error('加载图片线路预设失败', error)
  })

async function refreshDomainStatus() {
  try {
    const result = await commands.getApiDomainStatus()
    if (disposed) return
    if (result.status === 'ok') domainStatus.value = result.data
  } catch (error) {
    console.error('刷新接口域名状态失败', error)
  }
}

async function forceRefreshApiDomains() {
  if (refreshingDomains.value) return
  if (!flushPendingNetworkDrafts()) return
  refreshingDomains.value = true
  try {
    if (store.configIsDirty()) {
      await store.saveConfigNow()
    }
    const result = await commands.refreshApiDomainsNow()
    if (disposed) return
    if (result.status === 'ok') {
      domainStatus.value = result.data
      message.success('动态线路已刷新')
    } else {
      message.error(result.error.err_message)
    }
  } catch (error) {
    if (!disposed) message.error(getErrorMessage(error))
  } finally {
    if (!disposed) refreshingDomains.value = false
  }
}

const apiOptions = computed<Array<{ label: string; value: ApiDomainMode }>>(() => [
  { label: '自动优选', value: 'Auto' },
  ...store.apiDomainPresets.map((preset) => ({ label: `${preset.label} · ${preset.domain}`, value: preset.mode })),
  { label: '自定义地址', value: 'Custom' },
])

const apiDomainMode = computed<ApiDomainMode>({
  get: () => store.config?.apiDomainMode ?? 'Auto',
  set: (value) => {
    if (!store.config) return
    customApiDomainError.value = ''
    store.config.apiDomainMode = value
  },
})

const imageOptions = computed(() => [
  ...imagePresets.value.map((preset) => ({ label: `${preset.label} · ${preset.domain}`, value: preset.mode })),
  { label: '自定义地址', value: 'Custom' as const },
])

const imageAutoFailover = computed({
  get: () => store.config?.imageAutoFailover ?? true,
  set: (value: boolean) => {
    if (store.config) store.config.imageAutoFailover = value
  },
})

const proxyOptions: Array<{ label: string; value: ProxyMode }> = [
  { label: '直连（跟随系统 VPN）', value: 'NoProxy' },
  { label: 'HTTP 代理', value: 'Custom' },
  { label: 'SOCKS5 代理', value: 'Socks5' },
]

const proxyMode = computed<ProxyMode>({
  get: () => {
    const mode = store.config?.proxyMode ?? 'NoProxy'
    return mode === 'System' ? 'NoProxy' : mode
  },
  set: (value) => {
    if (!store.config) return
    proxyHostError.value = ''
    store.config.proxyMode = value
  },
})

const isManualProxy = computed(() => proxyMode.value === 'Custom' || proxyMode.value === 'Socks5')

const bypassProxyWhenVpn = computed({
  get: () => store.config?.bypassProxyWhenVpn ?? true,
  set: (value: boolean) => {
    if (store.config) store.config.bypassProxyWhenVpn = value
  },
})

const timeoutOptions = computed(() => {
  const base = [
    { label: '快速 (10 秒)', value: 10 },
    { label: '标准 (20 秒)', value: 20 },
    { label: '弱网 (35 秒)', value: 35 },
  ]
  const current = store.config?.networkTimeoutSecs ?? 20
  if (!base.some((item) => item.value === current)) {
    base.push({ label: `自定义 (${current} 秒)`, value: current })
  }
  return base
})

const networkTimeoutSecs = computed({
  get: () => store.config?.networkTimeoutSecs ?? 20,
  set: (value: number) => {
    if (store.config) store.config.networkTimeoutSecs = Math.min(60, Math.max(5, Math.round(value)))
  },
})

const networkKey = computed(() => {
  const config = store.config
  return config
    ? JSON.stringify([
        config.apiDomainMode,
        config.customApiDomain,
        config.imageDomainMode,
        config.customImageDomain,
        config.proxyMode,
        config.proxyHost,
        config.proxyPort,
        config.bypassProxyWhenVpn,
      ])
    : ''
})

watch(networkKey, () => {
  if (applyingFastest.value) return
  cancelRunningSpeedTest()
  checkGeneration++
  speedGeneration++
  checking.value = false
  speedReport.value = undefined
  speedError.value = ''
  checkResult.value = undefined
  networkError.value = ''
  void refreshDomainStatus()
})

function subscribeVpnWatch() {
  stopVpnWatch?.()
  stopVpnWatch = watchNetworkVpn((active, currentNetworkKey) => {
    const changed =
      lastVpnActive !== undefined && (lastVpnActive !== active || lastNetworkPathKey !== currentNetworkKey)
    lastVpnActive = active
    lastNetworkPathKey = currentNetworkKey
    if (!changed) return
    cancelRunningSpeedTest()
    checkGeneration++
    speedGeneration++
    checking.value = false
    speedReport.value = undefined
    speedError.value = ''
    checkResult.value = undefined
    networkError.value = ''
    void refreshDomainStatus()
  })
}

function cancelRunningSpeedTest() {
  if (!speedTesting.value) return
  void commands.cancelImageSpeedTest().catch(() => {
    /* 旧后端没有该命令 */
  })
}

function onlineSampleId() {
  const pickedId = store.pickedComic?.id
  if (pickedId !== undefined && pickedId > 0) return pickedId
  return (
    store.searchResult?.content.find(({ id }) => (id ?? 0) > 0)?.id ??
    store.getWeeklyResult?.list.find(({ id }) => (id ?? 0) > 0)?.id
  )
}

async function testImageSpeed() {
  if (!store.config || speedTesting.value) return
  if (!flushPendingNetworkDrafts()) return
  // 若草稿归并改写了 store.config，先让 networkKey watcher 在本轮冲刷完毕，避免作废刚发起的测速代数
  await nextTick()
  if (disposed || !store.config || speedTesting.value) return
  const current = ++speedGeneration
  const runId = ++activeSpeedRunId
  speedTesting.value = true
  speedReport.value = undefined
  speedError.value = ''
  armSpeedTimeout(runId, current)
  try {
    // 无前端样本时传 null，交由后端自动拉取实时作品 ID 或回退内置公开封面样本，消除冷启动测速死锁
    const sampleId = onlineSampleId() ?? null
    const result = await commands.testImageDownloadSpeed({ ...store.config }, sampleId)
    if (disposed || current !== speedGeneration || runId !== activeSpeedRunId) return
    if (result.status === 'error') speedError.value = result.error.err_message
    else speedReport.value = result.data
  } catch (error) {
    if (current === speedGeneration && !disposed && runId === activeSpeedRunId)
      speedError.value = getErrorMessage(error)
  } finally {
    if (runId === activeSpeedRunId) {
      clearSpeedTimeout()
      speedTesting.value = false
    }
  }
}

async function applyFastestImageDomain() {
  const best = speedReport.value?.best
  const config = store.config
  if (!best || !config || applyingFastest.value) return
  applyingFastest.value = true
  const previous = config.imageDomainMode
  const previousReport = speedReport.value
  config.imageDomainMode = best
  try {
    await store.saveConfigNow()
    message.success('已切换至最快图片线路')
  } catch (error) {
    config.imageDomainMode = previous
    await nextTick()
    speedReport.value = previousReport
    message.error(`图片线路未能保存：${getErrorMessage(error)}`)
  } finally {
    applyingFastest.value = false
  }
}

function formatSpeed(bytesPerSecond: number) {
  return `${(bytesPerSecond / 1024 / 1024).toFixed(2)} MB/s`
}

async function checkNetwork() {
  if (!store.config || checking.value) return
  if (!flushPendingNetworkDrafts()) return
  await nextTick()
  if (disposed || !store.config || checking.value) return
  const current = ++checkGeneration
  checking.value = true
  checkResult.value = undefined
  networkError.value = ''
  try {
    const result = await commands.checkNetwork({ ...store.config }, onlineSampleId() ?? null)
    if (disposed || current !== checkGeneration) return
    if (result.status === 'error') networkError.value = result.error.err_message
    else checkResult.value = result.data
  } catch (error) {
    if (current === checkGeneration && !disposed) networkError.value = getErrorMessage(error)
  } finally {
    if (current === checkGeneration) checking.value = false
  }
}
</script>

<template>
  <div v-if="store.config" class="network-panel">
    <!-- 1. 接口与图片线路 -->
    <section class="group">
      <div class="field">
        <div class="field-top">
          <label class="field-label">接口线路</label>
          <JmButton
            size="tiny"
            quaternary
            class="inline-action-btn"
            :loading="refreshingDomains"
            @click="forceRefreshApiDomains">
            <template #icon><JmIcon name="refresh" :size="14" aria-hidden="true" /></template>
            刷新线路池
          </JmButton>
        </div>
        <JmSelect v-model:value="apiDomainMode" :options="apiOptions" title="接口线路" />
        <template v-if="store.config.apiDomainMode === 'Custom'">
          <JmInput
            v-model:value="draftCustomApiDomain"
            placeholder="域名（支持直接粘贴网址自动提取）"
            clearable
            aria-label="自定义接口域名"
            @blur="commitCustomApiDomain"
            @keyup.enter="commitCustomApiDomain" />
          <span v-if="customApiDomainError" class="draft-error">{{ customApiDomainError }}</span>
        </template>
      </div>

      <div class="field">
        <div class="field-top">
          <label class="field-label">图片线路</label>
          <JmButton size="tiny" secondary class="inline-action-btn" :loading="speedTesting" @click="testImageSpeed">
            测速全部图片线路
          </JmButton>
        </div>
        <JmSelect v-model:value="store.config.imageDomainMode" :options="imageOptions" title="图片线路" />
        <template v-if="store.config.imageDomainMode === 'Custom'">
          <JmInput
            v-model:value="draftCustomImageDomain"
            placeholder="域名（支持直接粘贴网址自动提取）"
            clearable
            aria-label="自定义图片域名"
            @blur="commitCustomImageDomain"
            @keyup.enter="commitCustomImageDomain" />
          <span v-if="customImageDomainError" class="draft-error">{{ customImageDomainError }}</span>
        </template>

        <JmAlert v-if="speedError" type="error" :show-icon="false">{{ speedError }}</JmAlert>
        <div v-if="speedReport" class="speed-results">
          <p class="speed-head">{{ speedReport.vpnActive ? 'VPN 已开启' : '当前网络' }} · 本次实际结果</p>
          <div v-for="result in speedReport.results" :key="result.mode" class="speed-result">
            <span>{{ result.label }} · {{ result.domain }}</span>
            <strong v-if="result.bytesPerSecond != null">
              {{ formatSpeed(result.bytesPerSecond) }} · {{ result.elapsedMs }} ms
              <template
                v-if="result.successfulSamples != null && result.successfulSamples < speedReport.sampleRequests">
                · {{ result.successfulSamples }}/{{ speedReport.sampleRequests }}
              </template>
            </strong>
            <span v-else class="speed-error">{{ result.error }}</span>
          </div>
          <JmButton
            v-if="speedReport.best"
            type="primary"
            block
            :loading="applyingFastest"
            @click="applyFastestImageDomain">
            使用最快线路
          </JmButton>
        </div>
      </div>

      <div class="row">
        <div class="row-copy">
          <strong>图片失败自动换线</strong>
        </div>
        <JmSwitch v-model:value="imageAutoFailover" aria-label="图片下载失败自动换线" />
      </div>
    </section>

    <!-- 2. 代理与超时 -->
    <section class="group">
      <div class="field">
        <label class="field-label">代理方式</label>
        <JmSelect v-model:value="proxyMode" :options="proxyOptions" title="代理方式" />
      </div>

      <template v-if="isManualProxy">
        <div class="proxy-grid">
          <div class="field">
            <label class="field-label">主机</label>
            <JmInput
              v-model:value="draftProxyHost"
              placeholder="127.0.0.1（支持粘贴 IP:端口）"
              clearable
              aria-label="代理主机"
              @blur="commitProxyHost"
              @keyup.enter="commitProxyHost" />
          </div>
          <div class="field">
            <label class="field-label">端口</label>
            <JmInputNumber
              :value="draftProxyPort"
              placeholder="7890"
              :min="1"
              :max="65535"
              :precision="0"
              :show-button="false"
              aria-label="代理端口"
              @update:value="onProxyPortUpdate"
              @blur="commitProxyPort" />
          </div>
        </div>
        <span v-if="proxyHostError" class="draft-error proxy-error">{{ proxyHostError }}</span>

        <div class="row">
          <div class="row-copy">
            <strong>VPN 开启时跳过此代理</strong>
          </div>
          <JmSwitch v-model:value="bypassProxyWhenVpn" aria-label="VPN 开启时跳过此代理" />
        </div>
      </template>

      <div class="field">
        <label class="field-label">请求超时</label>
        <JmSelect v-model:value="networkTimeoutSecs" :options="timeoutOptions" title="请求超时" />
      </div>
    </section>

    <!-- 3. 连接诊断 -->
    <section class="group">
      <div v-if="domainStatus" class="domain-status-bar">
        <span>{{ domainStatus.message }}</span>
      </div>
      <div class="check-action">
        <JmButton secondary block :loading="checking" @click="checkNetwork">
          <template #icon><JmIcon name="refresh" :size="16" aria-hidden="true" /></template>
          检查连接
        </JmButton>
      </div>
      <div v-if="networkError" class="check-alert">
        <JmAlert type="error" :show-icon="false">{{ networkError }}</JmAlert>
      </div>
      <div v-if="checkResult" class="probe-list" aria-live="polite">
        <div
          v-for="probe in [checkResult.api, checkResult.image, checkResult.domain]"
          :key="probe.label"
          class="probe"
          :data-state="probe.state">
          <div>
            <strong>{{ probe.label }}</strong>
            <span>
              {{ probe.state === 'Passed' ? '正常' : probe.state === 'Skipped' ? '跳过' : '异常' }}
              <template v-if="probe.elapsedMs !== null">· {{ probe.elapsedMs }} ms</template>
            </span>
          </div>
          <p v-if="probe.state === 'Failed'">{{ probe.message }}</p>
        </div>
      </div>
    </section>
  </div>
</template>

<style scoped src="./settingsShared.css"></style>

<style scoped>
.field-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.inline-action-btn {
  min-height: 28px !important;
  height: 28px !important;
  padding: 0 10px !important;
  font-size: var(--jm-fs-xs);
}

.draft-error {
  color: var(--jm-danger);
  font-size: var(--jm-fs-xs);
  line-height: 1.4;
}

.proxy-error {
  padding: 0 12px 4px;
}

.proxy-grid {
  display: grid;
  grid-template-columns: minmax(0, 1fr) 112px;
  gap: 8px;
  padding: 2px 12px 8px;
}

.proxy-grid .field {
  padding: 0;
}

.speed-results {
  display: flex;
  flex-direction: column;
  gap: 6px;
  margin-top: 4px;
  padding: 10px 12px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-md);
  background: var(--jm-sunken);
}

.speed-head {
  margin: 0;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
}

.speed-result {
  display: flex;
  flex-direction: row;
  align-items: flex-start;
  justify-content: space-between;
  gap: 10px;
  padding: 7px 0;
  border-bottom: 1px solid var(--jm-line);
  font-size: var(--jm-fs-xs);
}

.speed-result:last-of-type {
  border-bottom: 0;
}

.speed-result > span:first-child,
.speed-error {
  overflow-wrap: anywhere;
}

.speed-result strong {
  flex-shrink: 0;
  color: var(--jm-brand);
  font-variant-numeric: tabular-nums;
}

.speed-error {
  color: var(--jm-danger);
}

.domain-status-bar {
  padding: 10px 12px 2px;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  line-height: 1.5;
}

.check-action {
  padding: 8px 12px 10px;
}

.check-alert {
  padding: 0 12px 10px;
}

.probe-list {
  display: grid;
  gap: 8px;
  padding: 0 12px 10px;
}

.probe {
  padding: 11px 13px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-md);
  background: var(--jm-sunken);
}

.probe > div {
  display: flex;
  flex-wrap: wrap;
  justify-content: space-between;
  gap: 8px;
  font-size: var(--jm-fs-sm);
  font-variant-numeric: tabular-nums;
}

.probe p {
  margin: 6px 0 0;
  color: var(--jm-text-2);
  font-size: var(--jm-fs-xs);
  line-height: 1.6;
  overflow-wrap: anywhere;
}

.probe[data-state='Passed'] span {
  color: var(--jm-success);
}

.probe[data-state='Failed'] span {
  color: var(--jm-danger);
}
</style>
