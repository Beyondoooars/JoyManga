import { computed, nextTick, ref, watch } from 'vue'
import { commands, type ApiDomainPreset, type Config } from '../bindings.ts'
import { hasConfigChanges, mergeServerConfig } from '../utils/configState.ts'
import { resolveImageDomain } from '../utils/imageDomain.ts'

export function createConfiguration(options: {
  onDownloadDirectoryChanged: () => void
  onCredentialsChanged: () => void
}) {
  // Config 的 IPC 字段均为标量，浅拷贝即可隔离快照，并兼容旧 WebView。
  const config = ref<Config>()
  const authoritativeConfig = ref<Config>()
  const apiDomainPresets = ref<ApiDomainPreset[]>([])
  const vpnActive = ref(false)
  /** 网络/代理/线路变化或清缓存后单调递增，唤醒 <KeepAlive> 中曾裂图的在线封面与头像自动重试。 */
  const coverRetryEpoch = ref(0)
  /** 恢复备份/重置设置等权威覆写发生时单调递增，通知设置面板清空脏草稿报错态。 */
  const configResetEpoch = ref(0)
  const imageDomain = computed(() => resolveImageDomain(config.value?.imageDomainMode, config.value?.customImageDomain))
  const shouldProxyOnlineImages = computed(() => {
    const cfg = config.value
    if (!cfg) return false
    const manualProxy = cfg.proxyMode === 'Custom' || cfg.proxyMode === 'Socks5'
    if (!manualProxy) return false
    if (vpnActive.value && (cfg.bypassProxyWhenVpn ?? true)) return false
    return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
  })
  const onlineCoverUrl = (comicId: number, directUrl: string, proxyUrl: string) =>
    comicId > 0 && shouldProxyOnlineImages.value ? proxyUrl : directUrl

  function bumpCoverRetryEpoch() {
    coverRetryEpoch.value++
  }

  function setVpnActive(active: boolean) {
    if (vpnActive.value !== active) {
      vpnActive.value = active
      coverRetryEpoch.value++
    }
  }

  let inFlightConfigSnapshot: Config | undefined
  let lastScheduledSnapshot: Config | undefined

  function applyConfig(server: Config, discardLocal = false, mergeBaseOverride?: Config) {
    if (authoritativeConfig.value && (server.revision ?? 0) < (authoritativeConfig.value.revision ?? 0)) return
    const old = authoritativeConfig.value
    const previousDownloadDir = config.value?.downloadDir
    const previousCredentials =
      config.value === undefined ? undefined : `${config.value.username}\u0000${config.value.password}`
    const mergeBase = mergeBaseOverride ?? inFlightConfigSnapshot ?? old
    if (discardLocal) {
      lastScheduledSnapshot = undefined
      configResetEpoch.value++
    }
    const prevNetSig = old
      ? `${old.proxyMode}|${old.proxyHost}|${old.proxyPort}|${old.bypassProxyWhenVpn}|${old.imageDomainMode}|${old.customImageDomain}|${old.imageAutoFailover}`
      : ''
    const nextNetSig = `${server.proxyMode}|${server.proxyHost}|${server.proxyPort}|${server.bypassProxyWhenVpn}|${server.imageDomainMode}|${server.customImageDomain}|${server.imageAutoFailover}`
    config.value = discardLocal ? { ...server } : mergeServerConfig(config.value, mergeBase, server)
    authoritativeConfig.value = { ...server }
    if (old !== undefined && prevNetSig !== nextNetSig) {
      coverRetryEpoch.value++
    }
    if (
      (old !== undefined && old.downloadDir !== server.downloadDir) ||
      (previousDownloadDir !== undefined && previousDownloadDir !== config.value.downloadDir)
    ) {
      options.onDownloadDirectoryChanged()
    }
    // 记住的账密被服务端配置改写（重置/恢复/退出登录）时，账号页表单要重新同步
    if (
      previousCredentials !== undefined &&
      previousCredentials !== `${config.value.username}\u0000${config.value.password}`
    ) {
      options.onCredentialsChanged()
    }
  }

  function configIsDirty(baseOverride = inFlightConfigSnapshot ?? authoritativeConfig.value) {
    return !!config.value && !!baseOverride && hasConfigChanges(config.value, baseOverride)
  }

  async function persistConfig(snapshot = config.value, base = authoritativeConfig.value) {
    if (!snapshot || !base) throw new Error('配置尚未加载')
    const clonedSnapshot = { ...snapshot }
    const clonedBase = { ...base }
    inFlightConfigSnapshot = clonedSnapshot
    try {
      const result = await commands.saveConfig(clonedSnapshot, clonedBase)
      if (result.status === 'error') throw new Error(`${result.error.err_title}：${result.error.err_message}`)
      applyConfig(result.data, false, clonedSnapshot)
    } finally {
      if (inFlightConfigSnapshot === clonedSnapshot) inFlightConfigSnapshot = undefined
    }
  }

  const configMaintenanceInProgress = ref(false)
  let configAutoSaveEnabled = false
  let configSaveRevision = 0
  let configSaveTimer: ReturnType<typeof setTimeout> | undefined
  let configSaveQueue: Promise<void> = Promise.resolve()
  let pendingConfigSave: { revision: number; snapshot: Config; base: Config } | undefined
  let configSaveErrorHandler: ((error: unknown) => void) | undefined

  function clearPendingConfigSaveTimer() {
    if (configSaveTimer !== undefined) {
      clearTimeout(configSaveTimer)
      configSaveTimer = undefined
    }
  }

  function enqueueConfigSave(item: { revision: number; snapshot: Config; base: Config }) {
    configSaveQueue = configSaveQueue
      .catch((error) => {
        console.error('上一次配置保存任务异常退出', error)
      })
      .then(async () => {
        if (item.revision !== configSaveRevision || configMaintenanceInProgress.value) return
        if (lastScheduledSnapshot === item.snapshot) lastScheduledSnapshot = undefined
        const snapshot = config.value ? { ...config.value } : item.snapshot
        const base = authoritativeConfig.value ? { ...authoritativeConfig.value } : item.base
        if (!hasConfigChanges(snapshot, base)) return
        try {
          await persistConfig(snapshot, base)
        } catch (error) {
          console.error(error)
          if (!configMaintenanceInProgress.value) {
            if (item.revision === configSaveRevision) {
              if (authoritativeConfig.value) {
                lastScheduledSnapshot = undefined
                config.value = { ...authoritativeConfig.value }
              }
            } else if (config.value && authoritativeConfig.value) {
              // 若本轮失败在途期间用户又合法修改了其他字段，只精确回滚本次失败快照中改动且未被二次覆写的字段
              const rolled = { ...config.value }
              const keys = Object.keys(snapshot) as Array<keyof Config>
              for (const key of keys) {
                if (snapshot[key] !== base[key] && rolled[key] === snapshot[key]) {
                  ;(rolled as Record<string, unknown>)[key] = authoritativeConfig.value[key]
                }
              }
              lastScheduledSnapshot = undefined
              config.value = rolled
            }
            configSaveErrorHandler?.(error)
          }
        }
      })
  }

  function flushPendingConfigSave() {
    if (!configAutoSaveEnabled || configMaintenanceInProgress.value) return
    clearPendingConfigSaveTimer()
    const next = pendingConfigSave
    pendingConfigSave = undefined
    if (next && next.revision === configSaveRevision) {
      enqueueConfigSave(next)
    }
  }

  function enableConfigAutoSave(onError?: (error: unknown) => void) {
    configSaveErrorHandler = onError
    configAutoSaveEnabled = true
  }

  function disableConfigAutoSave({ flush = false } = {}) {
    configSaveErrorHandler = undefined
    if (flush) flushPendingConfigSave()
    configAutoSaveEnabled = false
    clearPendingConfigSaveTimer()
    pendingConfigSave = undefined
    lastScheduledSnapshot = undefined
  }

  watch(
    () => config.value,
    (nextConfig) => {
      if (!configAutoSaveEnabled || nextConfig === undefined || configMaintenanceInProgress.value) {
        return
      }
      const effectiveBase = inFlightConfigSnapshot ?? authoritativeConfig.value
      if (!effectiveBase) return
      if (!hasConfigChanges(nextConfig, effectiveBase)) {
        configSaveRevision++
        pendingConfigSave = undefined
        lastScheduledSnapshot = undefined
        clearPendingConfigSaveTimer()
        return
      }
      if (lastScheduledSnapshot && !hasConfigChanges(nextConfig, lastScheduledSnapshot)) {
        return
      }
      const revision = ++configSaveRevision
      const snapshot = { ...nextConfig }
      lastScheduledSnapshot = snapshot
      const base = { ...effectiveBase }
      pendingConfigSave = { revision, snapshot, base }
      clearPendingConfigSaveTimer()
      configSaveTimer = setTimeout(() => {
        configSaveTimer = undefined
        const next = pendingConfigSave
        pendingConfigSave = undefined
        if (next) enqueueConfigSave(next)
      }, 400)
    },
    { deep: true },
  )

  async function runConfigMaintenance<T>(action: () => Promise<T>): Promise<T> {
    if (configMaintenanceInProgress.value) throw new Error('配置维护正在进行，请稍后重试')
    configMaintenanceInProgress.value = true
    configSaveRevision++
    pendingConfigSave = undefined
    lastScheduledSnapshot = undefined
    clearPendingConfigSaveTimer()
    try {
      await configSaveQueue
      return await action()
    } finally {
      await nextTick()
      configMaintenanceInProgress.value = false
      // 维护窗口期间用户顺手修改过的未禁用设置项不能静默丢失：解锁后若仍有脏字段立即补排一次自动保存。
      if (configAutoSaveEnabled && !pendingConfigSave && config.value && configIsDirty()) {
        const effectiveBase = inFlightConfigSnapshot ?? authoritativeConfig.value
        if (effectiveBase) {
          const revision = ++configSaveRevision
          const snapshot = { ...config.value }
          lastScheduledSnapshot = snapshot
          pendingConfigSave = { revision, snapshot, base: { ...effectiveBase } }
          clearPendingConfigSaveTimer()
          configSaveTimer = setTimeout(() => {
            configSaveTimer = undefined
            const next = pendingConfigSave
            pendingConfigSave = undefined
            if (next) enqueueConfigSave(next)
          }, 400)
        }
      }
    }
  }
  async function saveConfigNow() {
    await runConfigMaintenance(async () => {
      if (!config.value) throw new Error('配置尚未加载')
      await persistConfig()
    })
  }

  return {
    config,
    authoritativeConfig,
    apiDomainPresets,
    vpnActive,
    setVpnActive,
    coverRetryEpoch,
    bumpCoverRetryEpoch,
    configResetEpoch,
    imageDomain,
    shouldProxyOnlineImages,
    onlineCoverUrl,
    applyConfig,
    persistConfig,
    configIsDirty,
    configMaintenanceInProgress,
    enableConfigAutoSave,
    disableConfigAutoSave,
    flushPendingConfigSave,
    runConfigMaintenance,
    saveConfigNow,
  }
}
