<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onDeactivated, ref, watch } from 'vue'
import { commands } from '../bindings.ts'
import { useMessage } from 'naive-ui'
import FloatLabelInput from '../components/FloatLabelInput.vue'
import DailyCheckInCard from '../components/DailyCheckInCard.vue'
import { useStore } from '../store.ts'
import { getErrorMessage, formatCommandError } from '../utils/errors.ts'
import { compactNumber, expProgress } from '../utils/dailyCheckIn.ts'
import { useOnlineAvatar } from '../composables/useOnlineImage.ts'
import { useBackHandler } from '../composables/useAndroidBack.ts'
import JmIcon from '../components/JmIcon.vue'

const store = useStore()
const message = useMessage()
// 模板里通过这个计算属性读取资料，避免 vue-tsc 3 在嵌套分支中丢失非空收窄
const userProfile = computed(() => store.userProfile)
const vault = computed(() => store.credentialVault)
const {
  src: avatarSrc,
  failed: avatarFailed,
  onError: handleAvatarError,
} = useOnlineAvatar(() => userProfile.value?.photo)

/** 金币与等级经验都挂在用户资料上，签到成功后后端会重新拉取资料并经会话事件推回来 */
const exp = computed(() => expProgress(store.userProfile))

const vaultBadge = computed(() => {
  if (!vault.value.hasCredentials) return { label: '未保存', tone: 'muted', icon: 'unlock' as const }
  if (vault.value.protectionMode === 'MasterPassphrase') {
    return vault.value.locked
      ? { label: '主口令已锁', tone: 'warn', icon: 'lock' as const }
      : { label: '主口令保护', tone: 'safe', icon: 'shield-check' as const }
  }
  return { label: '本机加密', tone: 'accent', icon: 'key' as const }
})

const vaultSubtitle = computed(() => {
  if (!vault.value.hasCredentials) return '本地未保存加密凭据，重启后需重新输入密码'
  const algo = vault.value.kdf ? `${vault.value.cipherSuite} · ${vault.value.kdf}` : vault.value.cipherSuite
  return `${vault.value.usernameHint} · ${algo}`
})

// 资料只在登录时写入 store，金币/经验会随时间变化：每次回到本页静默刷新一次。
// 失败不提示——签到卡自己会显示拉取失败，这里再弹一次只是噪音。
onActivated(() => {
  void store.refreshCredentialVault().catch(console.error)
  if (store.userProfile === undefined) return
  void commands
    .getUserProfile()
    .then((result) => {
      if (result.status === 'error') console.error(result.error)
    })
    .catch(console.error)
})

const username = ref('')
const password = ref('')
const remember = ref(true)
const autoLogin = ref(true)
const usePassphrase = ref(false)
const loginPassphrase = ref('')
const loginPassphraseConfirm = ref('')
const quickUnlockPassphrase = ref('')
const useManualForm = ref(false)

const loggingIn = ref(false)
const loggingOut = ref(false)
const vaultBusy = ref(false)
// 会话失效或用户主动重新登录时，改显示登录表单
const showLoginForm = ref(false)

type VaultModalMode = 'set-passphrase' | 'change-passphrase' | 'disable-passphrase' | 'unlock' | 'save-current'
const vaultModalMode = ref<VaultModalMode | null>(null)
const modalCurrentPassphrase = ref('')
const modalNewPassphrase = ref('')
const modalConfirmPassphrase = ref('')
const modalAccountPassword = ref('')
const modalAutoLogin = ref(true)
const modalUsePassphrase = ref(false)

const vaultModalTitle = computed(() => {
  switch (vaultModalMode.value) {
    case 'set-passphrase':
      return '设置主口令'
    case 'change-passphrase':
      return '修改主口令'
    case 'disable-passphrase':
      return '关闭主口令保护'
    case 'unlock':
      return '解锁凭据保险箱'
    case 'save-current':
      return '加密保存当前账号'
    default:
      return ''
  }
})

function clearSensitiveInputs() {
  password.value = ''
  loginPassphrase.value = ''
  loginPassphraseConfirm.value = ''
  quickUnlockPassphrase.value = ''
  modalCurrentPassphrase.value = ''
  modalNewPassphrase.value = ''
  modalConfirmPassphrase.value = ''
  modalAccountPassword.value = ''
}

function openVaultModal(mode: VaultModalMode) {
  modalCurrentPassphrase.value = ''
  modalNewPassphrase.value = ''
  modalConfirmPassphrase.value = ''
  modalAccountPassword.value = ''
  modalAutoLogin.value = true
  modalUsePassphrase.value = false
  vaultModalMode.value = mode
}

function closeVaultModal() {
  vaultModalMode.value = null
  modalCurrentPassphrase.value = ''
  modalNewPassphrase.value = ''
  modalConfirmPassphrase.value = ''
  modalAccountPassword.value = ''
}

useBackHandler(() => {
  if (vaultModalMode.value !== null) {
    closeVaultModal()
    return true
  }
  return false
}, 60)

watch(
  () => store.reloginRequested,
  (requested) => {
    if (!requested) return
    showLoginForm.value = true
    useManualForm.value = !vault.value.hasCredentials
    store.clearReloginRequest()
  },
  { immediate: true },
)

watch(
  () => store.accountFormRevision,
  () => {
    if (loggingIn.value) return
    clearSensitiveInputs()
    if (!vault.value.hasCredentials) {
      useManualForm.value = false
    }
  },
)

let disposed = false
let loginGeneration = 0
onBeforeUnmount(() => {
  disposed = true
  loginGeneration++
  store.manualLoginInProgress = false
  clearSensitiveInputs()
  if (loggingIn.value) void commands.cancelLogin().catch(console.error)
})

// 页面被 KeepAlive 缓存：切到别的标签后登录请求仍在跑，成功后会在后台改写配置并切走用户。
// 失活即取消（与旧弹窗关闭时行为一致）；返回本页后再点一次即可。
let cancelledByLeave = false
onDeactivated(() => {
  loginGeneration++
  store.manualLoginInProgress = false
  closeVaultModal()
  clearSensitiveInputs()
  if (loggingIn.value) {
    loggingIn.value = false
    cancelledByLeave = true
    void commands.cancelLogin().catch(console.error)
  }
})

async function onQuickVaultLogin() {
  if (loggingIn.value || !vault.value.hasCredentials) return
  const needsPassphrase = vault.value.protectionMode === 'MasterPassphrase' && vault.value.locked
  const pass = needsPassphrase ? quickUnlockPassphrase.value.trim() : null
  if (needsPassphrase && !pass) {
    message.error('请输入主口令解锁')
    return
  }

  const generation = ++loginGeneration
  const startEpoch = store.sessionEpoch
  loggingIn.value = true
  store.manualLoginInProgress = true
  cancelledByLeave = false
  try {
    const result = await commands.loginWithSavedCredentials(pass)
    const alreadyCommittedToStore =
      result.status === 'ok' &&
      result.data.sessionEpoch > startEpoch &&
      result.data.sessionEpoch === store.sessionEpoch &&
      store.userProfile?.uid === result.data.profile.uid
    if (
      disposed ||
      (!alreadyCommittedToStore &&
        (cancelledByLeave ||
          generation !== loginGeneration ||
          (result.status === 'ok' && result.data.sessionEpoch < store.sessionEpoch)))
    ) {
      return
    }
    if (result.status === 'error') {
      console.error(result.error)
      message.error(formatCommandError(result.error))
      return
    }
    const switched = store.applyLoginResult(result.data)
    showLoginForm.value = false
    useManualForm.value = false
    quickUnlockPassphrase.value = ''
    void store.refreshCredentialVault().catch(console.error)
    if (!cancelledByLeave) {
      const route = store.apiDomainPresets.find((preset) => preset.mode === switched)
      message.success(switched ? `登录成功，已切换至${route?.label ?? switched}` : '登录成功')
    }
  } catch (error) {
    if (generation === loginGeneration && !disposed) {
      console.error(error)
      message.error(`登录失败：${getErrorMessage(error)}`)
    }
  } finally {
    if (generation === loginGeneration) {
      loggingIn.value = false
      store.manualLoginInProgress = false
    }
  }
}

async function onLogin() {
  if (store.config === undefined || loggingIn.value) return
  const cleanUsername = username.value.trim()
  const cleanPassword = password.value
  if (cleanUsername === '') {
    message.error('请输入用户名')
    return
  }
  if (cleanPassword === '') {
    message.error('请输入密码')
    return
  }
  let chosenPassphrase: string | null = null
  if (remember.value && usePassphrase.value) {
    const pass = loginPassphrase.value.trim()
    if (pass.length < 4) {
      message.error('主口令至少需要 4 个字符')
      return
    }
    if (pass !== loginPassphraseConfirm.value.trim()) {
      message.error('两次输入的主口令不一致')
      return
    }
    chosenPassphrase = pass
  }

  const generation = ++loginGeneration
  const startEpoch = store.sessionEpoch
  const rememberChoice = remember.value
  const autoLoginChoice = autoLogin.value
  loggingIn.value = true
  store.manualLoginInProgress = true
  cancelledByLeave = false
  try {
    const result = await commands.login(cleanUsername, cleanPassword)
    const alreadyCommittedToStore =
      result.status === 'ok' &&
      result.data.sessionEpoch > startEpoch &&
      result.data.sessionEpoch === store.sessionEpoch &&
      store.userProfile?.uid === result.data.profile.uid
    if (
      disposed ||
      (!alreadyCommittedToStore &&
        (cancelledByLeave ||
          generation !== loginGeneration ||
          (result.status === 'ok' && result.data.sessionEpoch < store.sessionEpoch)))
    ) {
      return
    }
    if (result.status === 'error') {
      console.error(result.error)
      message.error(formatCommandError(result.error))
      return
    }
    const switched = store.applyLoginResult(result.data)
    showLoginForm.value = false
    useManualForm.value = false
    if (rememberChoice) {
      const saveResult = await commands.saveCredentials(cleanUsername, cleanPassword, autoLoginChoice, chosenPassphrase)
      if (saveResult.status === 'ok') {
        store.applyCredentialVault(saveResult.data)
      } else {
        message.warning(`登录成功，但凭据加密保存失败：${saveResult.error.err_message}`)
      }
    }
    clearSensitiveInputs()
    if (!cancelledByLeave) {
      const route = store.apiDomainPresets.find((preset) => preset.mode === switched)
      message.success(switched ? `登录成功，已切换至${route?.label ?? switched}` : '登录成功')
    }
  } catch (error) {
    if (generation === loginGeneration && !disposed) {
      console.error(error)
      message.error(`登录失败：${getErrorMessage(error)}`)
    }
  } finally {
    if (generation === loginGeneration) {
      loggingIn.value = false
      store.manualLoginInProgress = false
    }
  }
}

async function handleLogout() {
  if (loggingOut.value || loggingIn.value) return
  loggingOut.value = true
  try {
    const result = await store.runConfigMaintenance(async () => {
      const logoutResult = await commands.logout()
      store.applyConfig(await commands.getConfig(), true)
      store.applySession(await commands.getSession())
      await store.refreshCredentialVault()
      return logoutResult
    })
    if (result.status === 'error') {
      message.error(result.error.err_message)
    } else {
      showLoginForm.value = false
      useManualForm.value = false
      username.value = ''
      clearSensitiveInputs()
      message.info('已退出登录并清除本地加密凭据')
    }
  } catch (error) {
    message.error(`退出登录失败：${getErrorMessage(error)}`)
  } finally {
    loggingOut.value = false
  }
}

async function cancelLogin() {
  try {
    await commands.cancelLogin()
  } catch (error) {
    message.error(`取消登录失败：${getErrorMessage(error)}`)
  }
}

async function toggleVaultAutoLogin(enabled: boolean) {
  if (vaultBusy.value || !vault.value.hasCredentials) return
  vaultBusy.value = true
  try {
    const result = await commands.setCredentialAutoLogin(enabled)
    if (result.status === 'error') {
      message.error(formatCommandError(result.error))
      return
    }
    store.applyCredentialVault(result.data)
    message.success(enabled ? '已开启自动登录' : '已关闭自动登录')
  } catch (error) {
    message.error(`更新自动登录设置失败：${getErrorMessage(error)}`)
  } finally {
    vaultBusy.value = false
  }
}

async function handleLockVault() {
  if (vaultBusy.value) return
  vaultBusy.value = true
  try {
    const status = await commands.lockCredentialVault()
    store.applyCredentialVault(status)
    message.info('凭据保险箱已锁定并清除内存密钥')
  } catch (error) {
    message.error(`锁定保险箱失败：${getErrorMessage(error)}`)
  } finally {
    vaultBusy.value = false
  }
}

async function handleClearVault() {
  if (vaultBusy.value || !vault.value.hasCredentials) return
  vaultBusy.value = true
  try {
    const result = await commands.clearSavedCredentials()
    if (result.status === 'error') {
      message.error(formatCommandError(result.error))
      return
    }
    store.applyCredentialVault(result.data)
    quickUnlockPassphrase.value = ''
    useManualForm.value = false
    message.success('已清除本地加密凭据')
  } catch (error) {
    message.error(`清除凭据失败：${getErrorMessage(error)}`)
  } finally {
    vaultBusy.value = false
  }
}

async function submitVaultModal() {
  const mode = vaultModalMode.value
  if (!mode || vaultBusy.value) return

  if (mode === 'unlock') {
    const pass = modalCurrentPassphrase.value.trim()
    if (!pass) {
      message.error('请输入主口令')
      return
    }
    vaultBusy.value = true
    try {
      const result = await commands.unlockCredentialVault(pass)
      if (result.status === 'error') {
        message.error(formatCommandError(result.error))
        return
      }
      store.applyCredentialVault(result.data)
      closeVaultModal()
      message.success('凭据保险箱已解锁')
    } catch (error) {
      message.error(`解锁失败：${getErrorMessage(error)}`)
    } finally {
      vaultBusy.value = false
    }
    return
  }

  if (mode === 'set-passphrase' || mode === 'change-passphrase') {
    const current = mode === 'change-passphrase' ? modalCurrentPassphrase.value.trim() : null
    if (mode === 'change-passphrase' && !current) {
      message.error('请输入当前主口令')
      return
    }
    const nextPass = modalNewPassphrase.value.trim()
    if (nextPass.length < 4) {
      message.error('新主口令至少需要 4 个字符')
      return
    }
    if (nextPass !== modalConfirmPassphrase.value.trim()) {
      message.error('两次输入的主口令不一致')
      return
    }
    vaultBusy.value = true
    try {
      const result = await commands.setCredentialMasterPassphrase(current, nextPass)
      if (result.status === 'error') {
        message.error(formatCommandError(result.error))
        return
      }
      store.applyCredentialVault(result.data)
      closeVaultModal()
      message.success(mode === 'set-passphrase' ? '已启用主口令加密保护' : '主口令已更新并重新加密凭据')
    } catch (error) {
      message.error(`操作失败：${getErrorMessage(error)}`)
    } finally {
      vaultBusy.value = false
    }
    return
  }

  if (mode === 'disable-passphrase') {
    const current = modalCurrentPassphrase.value.trim()
    if (!current) {
      message.error('请输入当前主口令')
      return
    }
    vaultBusy.value = true
    try {
      const result = await commands.disableCredentialMasterPassphrase(current)
      if (result.status === 'error') {
        message.error(formatCommandError(result.error))
        return
      }
      store.applyCredentialVault(result.data)
      closeVaultModal()
      message.success('已关闭主口令保护，切回本机自动加密')
    } catch (error) {
      message.error(`操作失败：${getErrorMessage(error)}`)
    } finally {
      vaultBusy.value = false
    }
    return
  }

  if (mode === 'save-current') {
    const currentUser = userProfile.value?.username?.trim() ?? ''
    if (!currentUser) {
      message.error('当前账号信息不完整')
      return
    }
    if (!modalAccountPassword.value) {
      message.error('请输入当前账号密码')
      return
    }
    let pass: string | null = null
    if (modalUsePassphrase.value) {
      const trimmed = modalNewPassphrase.value.trim()
      if (trimmed.length < 4) {
        message.error('主口令至少需要 4 个字符')
        return
      }
      if (trimmed !== modalConfirmPassphrase.value.trim()) {
        message.error('两次输入的主口令不一致')
        return
      }
      pass = trimmed
    }
    vaultBusy.value = true
    try {
      const result = await commands.saveCredentials(currentUser, modalAccountPassword.value, modalAutoLogin.value, pass)
      if (result.status === 'error') {
        message.error(formatCommandError(result.error))
        return
      }
      store.applyCredentialVault(result.data)
      closeVaultModal()
      message.success('账号凭据已加密存入保险箱')
    } catch (error) {
      message.error(`保存失败：${getErrorMessage(error)}`)
    } finally {
      vaultBusy.value = false
    }
  }
}

function openSettings() {
  store.openSettings()
}
</script>

<template>
  <div class="profile-page jm-scroll">
    <!-- 已登录：资料卡 + 签到 + 凭据保险箱 + 退出 -->
    <template v-if="userProfile !== undefined && !showLoginForm">
      <section class="profile-hero">
        <div class="hero-top">
          <div class="hero-avatar" aria-hidden="true">
            <img
              v-if="avatarSrc && !avatarFailed"
              :src="avatarSrc"
              alt=""
              class="hero-avatar-img"
              referrerpolicy="no-referrer"
              @error="handleAvatarError" />
            <JmIcon v-else name="user" :size="26" variant="duotone" class="hero-avatar-fallback" />
          </div>
          <div class="hero-identity">
            <div class="name-row">
              <strong class="hero-name">{{ userProfile?.username }}</strong>
              <span v-if="userProfile?.level_name || userProfile?.level" class="level-badge">
                {{ userProfile?.level_name || `Lv.${userProfile?.level}` }}
              </span>
            </div>
            <span class="hero-uid">UID {{ userProfile?.uid }}</span>
          </div>
          <button type="button" class="hero-settings" aria-label="打开设置" @click="store.openSettings()">
            <JmIcon name="settings" :size="19" variant="duotone" />
          </button>
        </div>

        <div class="hero-stats">
          <div class="hero-stat">
            <span class="stat-value">
              <JmIcon name="coin" :size="15" variant="duotone" class="stat-coin" />
              {{ compactNumber(userProfile?.coin ?? 0) }}
            </span>
            <span class="stat-label">金币</span>
          </div>
          <span class="stat-divider" aria-hidden="true"></span>
          <div class="hero-stat">
            <span class="stat-value">
              <JmIcon name="trending-up" :size="15" class="stat-exp" />
              {{ exp.current }}
            </span>
            <span class="stat-label">经验</span>
          </div>
          <span class="stat-divider" aria-hidden="true"></span>
          <div class="hero-stat">
            <span class="stat-value">
              <JmIcon name="heart" :size="15" variant="duotone" class="stat-heart" />
              {{ compactNumber(userProfile?.album_favorites ?? 0) }}
            </span>
            <span class="stat-label">收藏</span>
          </div>
        </div>

        <div
          class="exp-track"
          role="progressbar"
          :aria-valuenow="exp.percent"
          :aria-valuemin="0"
          :aria-valuemax="100"
          aria-label="等级经验">
          <span class="exp-fill" :style="{ width: `${exp.percent}%` }"></span>
        </div>
      </section>

      <DailyCheckInCard />

      <!-- 凭据保险箱 -->
      <section class="vault-card" aria-label="凭据保险箱">
        <div class="vault-head">
          <span class="vault-icon" :class="`is-${vaultBadge.tone}`" aria-hidden="true">
            <JmIcon :name="vaultBadge.icon" :size="18" variant="duotone" />
          </span>
          <div class="vault-meta">
            <div class="vault-title-row">
              <strong>凭据保险箱</strong>
              <span class="vault-pill" :class="`is-${vaultBadge.tone}`">{{ vaultBadge.label }}</span>
            </div>
            <p class="vault-sub">{{ vaultSubtitle }}</p>
          </div>
        </div>

        <template v-if="vault.hasCredentials">
          <div class="vault-switch-row">
            <div class="vault-switch-copy">
              <span>自动登录</span>
              <small v-if="vault.protectionMode === 'MasterPassphrase'">
                主口令模式下冷启动保持锁定，需手动解锁后登录
              </small>
              <small v-else>冷启动自动解密本地凭据并保持会话</small>
            </div>
            <n-switch
              size="small"
              :value="vault.autoLogin"
              :disabled="vaultBusy"
              @update:value="toggleVaultAutoLogin" />
          </div>

          <div class="vault-actions">
            <button
              v-if="vault.protectionMode === 'DeviceKey'"
              type="button"
              class="vault-chip is-primary"
              :disabled="vaultBusy"
              @click="openVaultModal('set-passphrase')">
              <JmIcon name="lock" :size="14" />
              <span>设置主口令</span>
            </button>
            <template v-else-if="vault.protectionMode === 'MasterPassphrase'">
              <button
                v-if="!vault.locked"
                type="button"
                class="vault-chip"
                :disabled="vaultBusy"
                @click="handleLockVault">
                <JmIcon name="lock" :size="14" />
                <span>立即锁定</span>
              </button>
              <button
                v-else
                type="button"
                class="vault-chip is-primary"
                :disabled="vaultBusy"
                @click="openVaultModal('unlock')">
                <JmIcon name="unlock" :size="14" />
                <span>解锁保险箱</span>
              </button>
              <button
                type="button"
                class="vault-chip"
                :disabled="vaultBusy"
                @click="openVaultModal('change-passphrase')">
                <JmIcon name="key" :size="14" />
                <span>修改主口令</span>
              </button>
              <button
                type="button"
                class="vault-chip"
                :disabled="vaultBusy"
                @click="openVaultModal('disable-passphrase')">
                <JmIcon name="unlock" :size="14" />
                <span>关闭主口令</span>
              </button>
            </template>
            <button type="button" class="vault-chip is-danger" :disabled="vaultBusy" @click="handleClearVault">
              <JmIcon name="trash" :size="14" />
              <span>清除凭据</span>
            </button>
          </div>
        </template>

        <div v-else class="vault-actions">
          <button
            type="button"
            class="vault-chip is-primary"
            :disabled="vaultBusy"
            @click="openVaultModal('save-current')">
            <JmIcon name="key" :size="14" />
            <span>加密保存当前账号</span>
          </button>
        </div>
      </section>

      <button type="button" class="logout-row" :disabled="loggingIn || loggingOut" @click="handleLogout">
        <JmIcon name="log-out" :size="18" />
        <span>退出登录</span>
      </button>
    </template>

    <!-- 未登录：保险箱一键登录 + 手动登录表单 + 设置入口 -->
    <template v-else>
      <section class="guest-hero">
        <span class="guest-mark" aria-hidden="true">
          <JmIcon name="user" :size="26" variant="duotone" />
        </span>
        <strong>账号登录</strong>
        <p v-if="userProfile !== undefined" class="relogin-tip">登录已过期，请重新登录</p>
      </section>

      <!-- 已保存加密凭据：保险箱快捷解锁登录 -->
      <section v-if="vault.hasCredentials" class="login-card vault-login-card">
        <div class="vault-head">
          <span class="vault-icon" :class="`is-${vaultBadge.tone}`" aria-hidden="true">
            <JmIcon :name="vaultBadge.icon" :size="18" variant="duotone" />
          </span>
          <div class="vault-meta">
            <div class="vault-title-row">
              <strong>{{ vault.usernameHint || '已存账号' }}</strong>
              <span class="vault-pill" :class="`is-${vaultBadge.tone}`">{{ vaultBadge.label }}</span>
            </div>
            <p class="vault-sub">{{ vault.cipherSuite }}{{ vault.kdf ? ` · ${vault.kdf}` : '' }}</p>
          </div>
        </div>

        <FloatLabelInput
          v-if="vault.protectionMode === 'MasterPassphrase' && vault.locked"
          label="主口令"
          v-model:value="quickUnlockPassphrase"
          type="password"
          @keydown.enter="onQuickVaultLogin" />

        <n-button
          type="primary"
          class="submit-login-btn"
          :loading="loggingIn"
          :disabled="loggingIn || vaultBusy"
          @click="onQuickVaultLogin">
          <template #icon>
            <JmIcon :name="vault.locked ? 'unlock' : 'log-in'" :size="18" />
          </template>
          {{ vault.locked ? '解锁并登录' : '使用已存凭据登录' }}
        </n-button>
        <n-button v-if="loggingIn" size="small" quaternary @click="cancelLogin">取消</n-button>

        <div class="vault-login-links">
          <button type="button" class="clear-cred-btn" @click="useManualForm = !useManualForm">
            {{ useManualForm ? '收起账号密码输入' : '使用其他账号' }}
          </button>
          <button type="button" class="clear-cred-btn" :disabled="vaultBusy" @click="handleClearVault">
            清除已存凭据
          </button>
        </div>
      </section>

      <!-- 手动账号密码登录表单 -->
      <section v-if="!vault.hasCredentials || useManualForm" class="login-card">
        <div class="form-fields">
          <FloatLabelInput label="用户名" v-model:value="username" @keydown.enter="onLogin" />
          <FloatLabelInput label="密码" v-model:value="password" type="password" @keydown.enter="onLogin" />
        </div>

        <div class="login-options">
          <n-checkbox v-model:checked="remember">加密保存凭据</n-checkbox>
          <n-checkbox v-if="remember" v-model:checked="autoLogin">自动登录</n-checkbox>
        </div>

        <div v-if="remember" class="passphrase-opt">
          <n-checkbox v-model:checked="usePassphrase">使用主口令额外加密（AES-256-GCM）</n-checkbox>
          <div v-if="usePassphrase" class="form-fields passphrase-fields">
            <FloatLabelInput
              label="主口令（至少 4 位）"
              v-model:value="loginPassphrase"
              type="password"
              @keydown.enter="onLogin" />
            <FloatLabelInput
              label="确认主口令"
              v-model:value="loginPassphraseConfirm"
              type="password"
              @keydown.enter="onLogin" />
          </div>
        </div>

        <n-button type="primary" class="submit-login-btn" :loading="loggingIn" :disabled="loggingIn" @click="onLogin">
          <template #icon><JmIcon name="log-in" :size="18" /></template>
          登录
        </n-button>
        <n-button v-if="loggingIn" size="small" quaternary @click="cancelLogin">取消</n-button>
        <n-button v-if="userProfile !== undefined" size="small" quaternary @click="showLoginForm = false">
          返回
        </n-button>
      </section>

      <button type="button" class="settings-row" @click="openSettings">
        <JmIcon name="settings" :size="18" />
        <span>设置</span>
        <JmIcon name="chevron-right" :size="16" class="row-chevron" />
      </button>
    </template>

    <!-- 凭据保险箱操作弹窗 -->
    <n-modal
      :show="vaultModalMode !== null"
      :mask-closable="!vaultBusy"
      @update:show="(v: boolean) => !v && closeVaultModal()">
      <div class="vault-modal" role="dialog" :aria-label="vaultModalTitle">
        <header class="vault-modal-head">
          <div class="vault-modal-title">
            <JmIcon name="lock" :size="18" variant="duotone" class="vault-modal-icon" />
            <strong>{{ vaultModalTitle }}</strong>
          </div>
          <button type="button" class="vault-modal-close" aria-label="关闭" @click="closeVaultModal">
            <JmIcon name="close" :size="16" />
          </button>
        </header>

        <div class="vault-modal-body">
          <p v-if="vaultModalMode === 'set-passphrase'" class="vault-modal-tip">
            启用后，本地凭据将使用 PBKDF2-HMAC-SHA256 + AES-256-GCM 加密。请妥善记忆主口令，遗忘后仅可清除重登。
          </p>
          <p v-else-if="vaultModalMode === 'change-passphrase'" class="vault-modal-tip">
            验证当前主口令后，将生成全新随机盐并重新加密已保存凭据。
          </p>
          <p v-else-if="vaultModalMode === 'disable-passphrase'" class="vault-modal-tip">
            验证主口令后将切换回本机密钥自动加密模式，冷启动可恢复自动登录。
          </p>
          <p v-else-if="vaultModalMode === 'unlock'" class="vault-modal-tip">
            输入主口令验证并解锁当前会话的凭据保险箱。
          </p>
          <p v-else-if="vaultModalMode === 'save-current'" class="vault-modal-tip">
            当前账号：{{ userProfile?.username }}。密码仅在本地加密存储，不上传也不写入明文配置。
          </p>

          <FloatLabelInput
            v-if="vaultModalMode === 'save-current'"
            label="当前账号密码"
            v-model:value="modalAccountPassword"
            type="password"
            @keydown.enter="submitVaultModal" />

          <FloatLabelInput
            v-if="
              vaultModalMode === 'change-passphrase' ||
              vaultModalMode === 'disable-passphrase' ||
              vaultModalMode === 'unlock'
            "
            label="当前主口令"
            v-model:value="modalCurrentPassphrase"
            type="password"
            @keydown.enter="submitVaultModal" />

          <template v-if="vaultModalMode === 'save-current'">
            <div class="login-options">
              <n-checkbox v-model:checked="modalAutoLogin">自动登录</n-checkbox>
              <n-checkbox v-model:checked="modalUsePassphrase">启用主口令</n-checkbox>
            </div>
          </template>

          <template
            v-if="
              vaultModalMode === 'set-passphrase' ||
              vaultModalMode === 'change-passphrase' ||
              (vaultModalMode === 'save-current' && modalUsePassphrase)
            ">
            <FloatLabelInput
              label="主口令（至少 4 位）"
              v-model:value="modalNewPassphrase"
              type="password"
              @keydown.enter="submitVaultModal" />
            <FloatLabelInput
              label="确认主口令"
              v-model:value="modalConfirmPassphrase"
              type="password"
              @keydown.enter="submitVaultModal" />
          </template>
        </div>

        <footer class="vault-modal-foot">
          <n-button quaternary :disabled="vaultBusy" @click="closeVaultModal">取消</n-button>
          <n-button type="primary" :loading="vaultBusy" :disabled="vaultBusy" @click="submitVaultModal">确认</n-button>
        </footer>
      </div>
    </n-modal>
  </div>
</template>

<style scoped>
.profile-page {
  display: flex;
  flex-direction: column;
  gap: 12px;
  padding-top: var(--safe-top);
  padding-bottom: 28px;
  background: var(--jm-bg);
}

/* 资料卡 */
.profile-hero {
  display: flex;
  flex-direction: column;
  gap: 14px;
  margin: 12px var(--jm-gutter) 0;
  padding: 16px;
  border: 1px solid var(--jm-brand-border);
  border-radius: var(--jm-r-xl);
  background:
    radial-gradient(120% 90% at 100% 0%, var(--jm-accent-soft) 0%, transparent 58%),
    linear-gradient(135deg, var(--jm-brand-soft) 0%, var(--jm-surface) 62%);
  box-shadow: var(--jm-shadow-1);
}

.hero-top {
  display: flex;
  align-items: center;
  gap: 13px;
}

.hero-avatar {
  display: grid;
  width: 58px;
  height: 58px;
  flex: 0 0 auto;
  place-items: center;
  overflow: hidden;
  border: 2px solid var(--jm-surface);
  border-radius: 50%;
  background: var(--jm-brand-soft);
  box-shadow:
    0 0 0 2px var(--jm-brand-ring),
    var(--jm-shadow-1);
}

.hero-avatar-img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.hero-avatar-fallback {
  color: var(--jm-brand);
}

.hero-identity {
  display: flex;
  min-width: 0;
  flex: 1;
  flex-direction: column;
  gap: 4px;
}

.name-row {
  display: flex;
  min-width: 0;
  align-items: center;
  gap: 7px;
}

.hero-name {
  overflow: hidden;
  max-width: 64%;
  color: var(--jm-text);
  font-size: 18px;
  font-weight: 700;
  letter-spacing: -0.02em;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.level-badge {
  flex: 0 0 auto;
  padding: 2px 8px;
  color: #fff;
  border-radius: var(--jm-r-pill);
  background: linear-gradient(135deg, var(--jm-brand) 0%, var(--jm-brand-hover) 100%);
  box-shadow: 0 2px 6px var(--jm-brand-ring);
  font-size: 10.5px;
  font-weight: 700;
  letter-spacing: 0.02em;
  white-space: nowrap;
}

.hero-uid {
  overflow: hidden;
  color: var(--jm-text-3);
  font-size: 11.5px;
  font-variant-numeric: tabular-nums;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.hero-stats {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 10px 12px;
  border-radius: var(--jm-r-lg);
  background: rgba(255, 255, 255, 0.76);
}

.hero-stat {
  display: flex;
  min-width: 0;
  flex: 1;
  flex-direction: column;
  align-items: center;
  gap: 3px;
}

.stat-value {
  display: inline-flex;
  align-items: center;
  gap: 4px;
  color: var(--jm-text);
  font-size: 16px;
  font-weight: 700;
  font-variant-numeric: tabular-nums;
  line-height: 1.15;
}

.stat-coin {
  color: var(--jm-coin);
}

.stat-exp {
  color: var(--jm-accent);
}

.stat-heart {
  color: var(--jm-brand);
}

.stat-label {
  overflow: hidden;
  max-width: 100%;
  color: var(--jm-text-3);
  font-size: 10.5px;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.stat-divider {
  width: 1px;
  height: 24px;
  flex: 0 0 auto;
  background: var(--jm-line);
}

.exp-track {
  height: 5px;
  overflow: hidden;
  border-radius: var(--jm-r-pill);
  background: rgba(23, 24, 28, 0.07);
}

.exp-fill {
  display: block;
  height: 100%;
  border-radius: inherit;
  background: linear-gradient(90deg, var(--jm-accent) 0%, var(--jm-brand) 100%);
  transition: width var(--jm-dur-slow) var(--jm-ease-out);
}

/* 设置入口：资料卡右上角 */
.hero-settings {
  display: grid;
  width: 38px;
  height: 38px;
  flex: 0 0 auto;
  margin-left: auto;
  align-self: flex-start;
  padding: 0;
  color: var(--jm-text-2);
  border: 0;
  border-radius: var(--jm-r-pill);
  background: var(--jm-surface);
  box-shadow: var(--jm-shadow-1);
  cursor: pointer;
  place-items: center;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.hero-settings:hover {
  color: var(--jm-brand);
  background: var(--jm-brand-soft);
}

.hero-settings:active {
  transform: scale(0.92);
}

/* 凭据保险箱卡 */
.vault-card {
  display: flex;
  flex-direction: column;
  gap: 12px;
  margin: 0 var(--jm-gutter);
  padding: 15px 16px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-lg);
  background: var(--jm-surface);
  box-shadow: var(--jm-shadow-1);
}

.vault-head {
  display: flex;
  align-items: center;
  gap: 11px;
}

.vault-icon {
  display: grid;
  width: 38px;
  height: 38px;
  flex: 0 0 auto;
  place-items: center;
  border-radius: var(--jm-r-md);
  background: var(--jm-sunken);
  color: var(--jm-text-3);
}

.vault-icon.is-safe {
  background: rgba(16, 185, 129, 0.12);
  color: #0f9b6e;
}

.vault-icon.is-accent {
  background: var(--jm-accent-soft);
  color: var(--jm-accent-deep);
}

.vault-icon.is-warn {
  background: var(--jm-warning-soft);
  color: var(--jm-warning);
}

.vault-meta {
  display: flex;
  min-width: 0;
  flex: 1;
  flex-direction: column;
  gap: 3px;
}

.vault-title-row {
  display: flex;
  align-items: center;
  gap: 7px;
}

.vault-title-row strong {
  color: var(--jm-text);
  font-size: var(--jm-fs-body);
  font-weight: 700;
}

.vault-pill {
  padding: 1px 7px;
  border-radius: var(--jm-r-pill);
  background: var(--jm-sunken);
  color: var(--jm-text-3);
  font-size: 10.5px;
  font-weight: 700;
  white-space: nowrap;
}

.vault-pill.is-safe {
  background: rgba(16, 185, 129, 0.12);
  color: #0f9b6e;
}

.vault-pill.is-accent {
  background: var(--jm-accent-soft);
  color: var(--jm-accent-deep);
}

.vault-pill.is-warn {
  background: var(--jm-warning-soft);
  color: var(--jm-warning);
}

.vault-sub {
  margin: 0;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  line-height: 1.45;
  overflow-wrap: anywhere;
}

.vault-switch-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding-top: 10px;
  border-top: 1px solid var(--jm-line);
}

.vault-switch-copy {
  display: flex;
  min-width: 0;
  flex-direction: column;
  gap: 2px;
}

.vault-switch-copy span {
  color: var(--jm-text);
  font-size: var(--jm-fs-sm);
  font-weight: 600;
}

.vault-switch-copy small {
  color: var(--jm-text-3);
  font-size: 11px;
  line-height: 1.4;
}

.vault-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 7px;
}

.vault-chip {
  display: inline-flex;
  height: 32px;
  align-items: center;
  gap: 5px;
  padding: 0 11px;
  color: var(--jm-text-2);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-pill);
  background: var(--jm-surface);
  font-size: var(--jm-fs-xs);
  font-weight: 600;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.vault-chip:active:not(:disabled) {
  transform: scale(0.96);
}

.vault-chip:disabled {
  opacity: 0.5;
  cursor: wait;
}

.vault-chip.is-primary {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
}

.vault-chip.is-danger {
  color: var(--jm-danger);
  border-color: var(--jm-danger-border);
  background: var(--jm-danger-soft);
}

/* 行式入口 */
.logout-row,
.settings-row {
  display: flex;
  min-height: 50px;
  align-items: center;
  gap: 9px;
  margin: 0 var(--jm-gutter);
  padding: 0 16px;
  color: var(--jm-text-2);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-lg);
  background: var(--jm-surface);
  font-size: var(--jm-fs-body);
  font-weight: 600;
  text-align: left;
  cursor: pointer;
  transition:
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.logout-row:hover:not(:disabled),
.settings-row:hover {
  border-color: var(--jm-line-strong);
  background: var(--jm-sunken);
}

.logout-row:active:not(:disabled),
.settings-row:active {
  transform: scale(0.99);
}

.logout-row {
  color: var(--jm-danger);
}

.logout-row:disabled {
  opacity: 0.55;
  cursor: wait;
}

.row-chevron {
  margin-left: auto;
  color: var(--jm-text-4);
}

/* 未登录 */
.guest-hero {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 8px;
  padding: 30px 24px 18px;
  text-align: center;
}

.guest-mark {
  display: grid;
  width: 58px;
  height: 58px;
  color: var(--jm-brand);
  place-items: center;
  border-radius: var(--jm-r-xl);
  background: linear-gradient(140deg, var(--jm-brand-soft), var(--jm-brand-tint));
  box-shadow: 0 0 0 6px rgba(251, 114, 153, 0.08);
}

.guest-hero strong {
  margin-top: 4px;
  color: var(--jm-text);
  font-size: 19px;
  font-weight: 700;
  letter-spacing: -0.02em;
}

.guest-hero p {
  max-width: 300px;
  margin: 0;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-sm);
  line-height: 1.6;
}

.guest-hero .relogin-tip {
  margin-top: 4px;
  padding: 8px 12px;
  color: var(--jm-warning);
  border-radius: var(--jm-r-md);
  background: var(--jm-warning-soft);
  font-size: var(--jm-fs-xs);
}

.login-card {
  display: flex;
  flex-direction: column;
  gap: 14px;
  margin: 0 var(--jm-gutter);
  padding: 16px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-lg);
  background: var(--jm-surface);
}

.vault-login-card {
  border-color: var(--jm-brand-border);
}

.vault-login-links {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.form-fields {
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.passphrase-opt {
  display: flex;
  flex-direction: column;
  gap: 10px;
  padding-top: 2px;
}

.passphrase-fields {
  gap: 10px;
}

.login-options {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 10px;
  font-size: var(--jm-fs-xs);
}

.clear-cred-btn {
  padding: 0;
  color: var(--jm-text-3);
  border: none;
  background: none;
  font-size: var(--jm-fs-xs);
  text-decoration: underline;
  cursor: pointer;
}

.clear-cred-btn:hover {
  color: var(--jm-brand);
}

.submit-login-btn {
  width: 100%;
  height: 46px;
  border-radius: var(--jm-r-md);
  box-shadow: 0 4px 14px rgba(251, 114, 153, 0.3);
  font-size: 15px;
  font-weight: 700;
}

/* 弹窗 */
.vault-modal {
  display: flex;
  width: min(400px, calc(100vw - 32px));
  flex-direction: column;
  gap: 14px;
  padding: 18px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-xl);
  background: var(--jm-surface);
  box-shadow: var(--jm-shadow-2);
}

.vault-modal-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.vault-modal-title {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  color: var(--jm-text);
  font-size: 16px;
}

.vault-modal-icon {
  color: var(--jm-brand);
}

.vault-modal-close {
  display: grid;
  width: 30px;
  height: 30px;
  padding: 0;
  color: var(--jm-text-3);
  border: 0;
  border-radius: var(--jm-r-pill);
  background: transparent;
  place-items: center;
  cursor: pointer;
}

.vault-modal-close:hover {
  background: var(--jm-sunken);
  color: var(--jm-text);
}

.vault-modal-body {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.vault-modal-tip {
  margin: 0;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-xs);
  line-height: 1.55;
}

.vault-modal-foot {
  display: flex;
  justify-content: flex-end;
  gap: 8px;
  padding-top: 4px;
}
</style>
