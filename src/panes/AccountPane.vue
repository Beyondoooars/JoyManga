<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onDeactivated, ref, watch } from 'vue'
import { commands } from '../bindings.ts'
import { useMessage } from '../ui/index.ts'
import FloatLabelInput from '../components/FloatLabelInput.vue'
import DailyCheckInCard from '../components/DailyCheckInCard.vue'
import { useStore } from '../store.ts'
import { getErrorMessage, formatCommandError } from '../utils/errors.ts'
import { compactNumber, expProgress } from '../utils/dailyCheckIn.ts'
import { useOnlineAvatar } from '../composables/useOnlineImage.ts'
import { useLayoutTier } from '../composables/useLayoutTier.ts'
import JmIcon from '../components/JmIcon.vue'
import ThemeToggleButton from '../components/ThemeToggleButton.vue'

const store = useStore()
const message = useMessage()
const { isPhone, isTablet } = useLayoutTier()
// 模板里通过这个计算属性读取资料，避免 vue-tsc 3 在嵌套分支中丢失非空收窄
const userProfile = computed(() => store.userProfile)
const {
  src: avatarSrc,
  failed: avatarFailed,
  onError: handleAvatarError,
} = useOnlineAvatar(() => userProfile.value?.photo)

/** 金币与等级经验都挂在用户资料上，签到成功后后端会重新拉取资料并经会话事件推回来 */
const exp = computed(() => expProgress(store.userProfile))

// 资料只在登录时写入 store，金币/经验会随时间变化：每次回到本页静默刷新一次。
// 失败不提示——签到卡自己会显示拉取失败，这里再弹一次只是噪音。
onActivated(() => {
  if (store.userProfile === undefined) return
  void commands
    .getUserProfile()
    .then((result) => {
      if (result.status === 'error') console.error(result.error)
    })
    .catch(console.error)
})

const username = ref<string>(store.config?.username ?? '')
const password = ref<string>(store.config?.password ?? '')
const remember = ref<boolean>(username.value !== '' && password.value !== '')
const hasSavedCredentials = computed(() => Boolean(store.config?.username || store.config?.password))
const loggingIn = ref(false)
const loggingOut = ref(false)
// 会话失效或用户主动重新登录时，改显示登录表单
const showLoginForm = ref(false)
watch(
  () => store.reloginRequested,
  (requested) => {
    if (!requested) return
    showLoginForm.value = true
    store.clearReloginRequest()
  },
  { immediate: true },
)
let disposed = false
let loginGeneration = 0
onBeforeUnmount(() => {
  disposed = true
  loginGeneration++
  store.manualLoginInProgress = false
  if (loggingIn.value) void commands.cancelLogin().catch(console.error)
})

// 页面被 KeepAlive 缓存：切到别的标签后登录请求仍在跑，成功后会在后台改写配置并切走用户。
// 失活即取消（与旧弹窗关闭时行为一致）；返回本页后再点一次即可。
let cancelledByLeave = false
onDeactivated(() => {
  loginGeneration++
  store.manualLoginInProgress = false
  if (loggingIn.value) {
    loggingIn.value = false
    cancelledByLeave = true
    void commands.cancelLogin().catch(console.error)
  }
})

// 表单初值只在 setup 时取一次，缓存复用会保留过期内容（清除账密后仍可被重新写回、
// 会话过期后旧密码仍显示）。配置或会话变化时按最新状态重建表单。
watch(
  () => [store.accountFormRevision, store.config?.username, store.config?.password] as const,
  () => {
    if (loggingIn.value) return
    username.value = store.config?.username ?? ''
    password.value = store.config?.password ?? ''
    remember.value = username.value !== '' && password.value !== ''
  },
)

async function onLogin() {
  if (store.config === undefined || loggingIn.value) {
    return
  }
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

  const generation = ++loginGeneration
  const startEpoch = store.sessionEpoch
  const rememberChoice = remember.value
  loggingIn.value = true
  store.manualLoginInProgress = true
  cancelledByLeave = false
  try {
    const result = await commands.login(cleanUsername, cleanPassword)
    // 若用户在后端 commit_login 完成瞬间切走了标签页（cancelLogin 晚于会话提交），
    // 后端全局会话已切到新账号，此时必须同步完成表单收起与记住密码配置写入，防止跨账号凭据错位。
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
    )
      return
    if (result.status === 'error') {
      console.error(result.error)
      message.error(formatCommandError(result.error))
      return
    }
    const switched = store.applyLoginResult(result.data)
    // 重新登录成功：收起登录表单、回到账号页
    showLoginForm.value = false
    if (!cancelledByLeave) {
      const route = store.apiDomainPresets.find((preset) => preset.mode === switched)
      message.success(switched ? `登录成功，已切换至${route?.label ?? switched}` : '登录成功')
    }
    if (rememberChoice) {
      store.config.username = cleanUsername
      store.config.password = cleanPassword
      store.config.autoLogin = true
    } else {
      store.config.username = ''
      store.config.password = ''
      store.config.autoLogin = false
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
      if (store.config) {
        store.config.username = ''
        store.config.password = ''
        store.config.autoLogin = false
      }
      const result = await commands.logout()
      store.applyConfig(await commands.getConfig(), true)
      store.applySession(await commands.getSession())
      return result
    })
    if (result.status === 'error') message.error(result.error.err_message)
    else {
      showLoginForm.value = false
      username.value = ''
      password.value = ''
      remember.value = false
      message.info('已退出登录并清除记住密码')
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

function openSettings() {
  store.openSettings()
}

async function clearUsernameAndPasswordInConfig() {
  if (store.config === undefined) return
  const previous = {
    username: store.config.username,
    password: store.config.password,
    autoLogin: store.config.autoLogin,
  }
  store.config.username = ''
  store.config.password = ''
  store.config.autoLogin = false
  try {
    await store.saveConfigNow()
    message.success('已清除配置文件中的记住密码')
  } catch (error) {
    store.config.username = previous.username
    store.config.password = previous.password
    store.config.autoLogin = previous.autoLogin
    message.error(`清除记住密码未能保存：${getErrorMessage(error)}`)
  }
}
</script>

<template>
  <div class="profile-page jm-scroll" :class="{ 'is-tablet': isTablet }">
    <!-- 已登录：资料卡 + 签到（平板端全宽铺满、右上放置退出登录且无重复设置齿轮；手机端右上保留深浅切换与设置齿轮） -->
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
          <div v-if="isPhone" class="hero-actions">
            <ThemeToggleButton />
            <button type="button" class="hero-settings" aria-label="打开设置" @click="store.openSettings()">
              <JmIcon name="settings" :size="18" variant="duotone" />
            </button>
          </div>
          <button
            v-else
            type="button"
            class="hero-logout-btn"
            :disabled="loggingIn || loggingOut"
            @click="handleLogout">
            <JmIcon name="log-out" :size="16" />
            <span>退出登录</span>
          </button>
        </div>

        <div class="hero-stats">
          <div class="hero-stat">
            <span class="stat-value is-accent">
              <JmIcon name="coin" :size="15" variant="duotone" class="stat-coin" />
              {{ compactNumber(userProfile?.coin ?? 0) }}
            </span>
            <span class="stat-label">金币</span>
          </div>
          <span class="stat-divider" aria-hidden="true"></span>
          <div class="hero-stat">
            <span class="stat-value is-accent">
              <JmIcon name="trending-up" :size="15" class="stat-exp" />
              {{ exp.current }}
            </span>
            <span class="stat-label">经验</span>
          </div>
          <span class="stat-divider" aria-hidden="true"></span>
          <div class="hero-stat">
            <span class="stat-value is-brand">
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

      <button v-if="isPhone" type="button" class="logout-row" :disabled="loggingIn || loggingOut" @click="handleLogout">
        <JmIcon name="log-out" :size="17" />
        <span>退出登录</span>
      </button>
    </template>

    <!-- 未登录：精简表单（手机端附底部设置入口；平板端设置由左侧导航进入） -->
    <template v-else>
      <div v-if="isPhone" class="guest-topbar">
        <ThemeToggleButton />
      </div>
      <section class="guest-hero">
        <span class="guest-mark" aria-hidden="true">
          <JmIcon name="user" :size="26" variant="duotone" />
        </span>
        <strong>账号登录</strong>
        <p v-if="userProfile !== undefined" class="relogin-tip">登录已过期，请重新登录</p>
      </section>

      <section class="login-card">
        <div class="form-fields">
          <FloatLabelInput label="用户名" v-model:value="username" @keydown.enter="onLogin" />
          <FloatLabelInput label="密码" v-model:value="password" type="password" @keydown.enter="onLogin" />
        </div>
        <div class="login-options">
          <JmCheckbox v-model:checked="remember">记住密码</JmCheckbox>
          <button
            v-if="hasSavedCredentials"
            type="button"
            class="clear-cred-btn"
            @click="clearUsernameAndPasswordInConfig">
            清除已存
          </button>
        </div>
        <JmButton
          type="primary"
          block
          class="submit-login-btn"
          :loading="loggingIn"
          :disabled="loggingIn"
          @click="onLogin">
          <template #icon><JmIcon name="log-in" :size="18" /></template>
          登录
        </JmButton>
        <JmButton v-if="loggingIn" size="small" quaternary block @click="cancelLogin">取消</JmButton>
        <JmButton v-if="userProfile !== undefined" size="small" quaternary block @click="showLoginForm = false">
          返回
        </JmButton>
      </section>

      <button v-if="isPhone" type="button" class="settings-row" @click="openSettings">
        <JmIcon name="settings" :size="18" />
        <span>设置</span>
        <JmIcon name="chevron-right" :size="16" class="row-chevron" />
      </button>
    </template>
  </div>
</template>

<style scoped>
.profile-page {
  display: flex;
  flex-direction: column;
  gap: 14px;
  padding-top: var(--safe-top);
  padding-bottom: 28px;
  background: var(--jm-bg);
}

.guest-topbar {
  display: flex;
  justify-content: flex-end;
  padding: 10px var(--jm-gutter) 0;
}

/* 资料卡：纯粉蓝 6% 轻渐层，平板与手机均全宽自然铺满 */
.profile-hero {
  display: flex;
  flex-direction: column;
  gap: 14px;
  margin: 14px var(--jm-gutter) 0;
  padding: 16px;
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-xl);
  background:
    radial-gradient(120% 90% at 100% 0%, rgba(0, 174, 236, 0.08) 0%, transparent 58%),
    linear-gradient(135deg, rgba(251, 114, 153, 0.08) 0%, var(--jm-surface) 62%);
  box-shadow: var(--jm-shadow-1);
}

.profile-page.is-tablet .profile-hero {
  margin-top: 20px;
  padding: 22px 24px;
  gap: 18px;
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
  max-width: 100%;
  overflow: hidden;
  text-overflow: ellipsis;
  padding: 2px 9px;
  color: var(--jm-brand);
  border: 1px solid var(--jm-brand-border);
  border-radius: var(--jm-r-pill);
  background: var(--jm-brand-soft);
  font-size: var(--jm-fs-2xs);
  font-weight: 700;
  letter-spacing: 0.02em;
  white-space: nowrap;
}

.hero-uid {
  overflow: hidden;
  color: var(--jm-text-3);
  font-size: var(--jm-fs-sm);
  font-variant-numeric: tabular-nums;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.hero-actions {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  gap: 8px;
  margin-left: auto;
  align-self: flex-start;
}

@media (max-width: 400px) {
  .profile-hero {
    padding: 12px;
  }
  .hero-top {
    gap: 9px;
  }
  .hero-avatar {
    width: 46px;
    height: 46px;
  }
  .name-row {
    flex-wrap: wrap;
    gap: 4px;
  }
  .hero-name {
    max-width: 100%;
    font-size: 17px;
  }
  .hero-actions {
    gap: 4px;
  }
}

.hero-logout-btn {
  display: inline-flex;
  height: 38px;
  flex: 0 0 auto;
  align-items: center;
  gap: 6px;
  margin-left: auto;
  padding: 0 14px;
  color: var(--jm-text-2);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-md);
  background: var(--jm-surface);
  font-size: var(--jm-fs-sm);
  font-weight: 600;
  cursor: pointer;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.hero-logout-btn:hover:not(:disabled) {
  color: var(--jm-brand);
  border-color: var(--jm-brand-border);
  background: var(--jm-brand-soft);
}

.hero-logout-btn:active:not(:disabled) {
  transform: scale(0.97);
}

.hero-stats {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  padding: 12px 14px;
  border-radius: var(--jm-r-lg);
  background: var(--jm-sunken);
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
  font-size: 17px;
  font-weight: 700;
  font-variant-numeric: tabular-nums;
  line-height: 1.15;
}

.stat-value.is-accent {
  color: var(--jm-accent);
}

.stat-value.is-brand {
  color: var(--jm-brand);
}

.stat-coin {
  color: var(--jm-accent);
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
  font-size: var(--jm-fs-xs);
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
  height: 6px;
  overflow: hidden;
  border-radius: var(--jm-r-pill);
  background: var(--jm-sunken);
}

.exp-fill {
  display: block;
  height: 100%;
  border-radius: inherit;
  background: var(--jm-brand);
  transition: width var(--jm-dur-slow) var(--jm-ease-out);
}

/* 设置入口：手机端资料卡右上角 */
.hero-settings {
  display: grid;
  width: var(--jm-icon-btn-size);
  height: var(--jm-icon-btn-size);
  flex: 0 0 auto;
  padding: 0;
  color: var(--jm-text-2);
  border: 1px solid var(--jm-line);
  border-radius: var(--jm-r-pill);
  background: var(--jm-surface);
  cursor: pointer;
  place-items: center;
  transition:
    color var(--jm-dur-fast) var(--jm-ease-out),
    background-color var(--jm-dur-fast) var(--jm-ease-out),
    border-color var(--jm-dur-fast) var(--jm-ease-out),
    transform var(--jm-dur-fast) var(--jm-ease-out);
}

.hero-settings:hover {
  color: var(--jm-brand);
  background: var(--jm-brand-soft);
}

.hero-settings:active {
  transform: scale(0.92);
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

.form-fields {
  display: flex;
  flex-direction: column;
  gap: 14px;
}

.login-options {
  display: flex;
  align-items: center;
  justify-content: space-between;
  font-size: var(--jm-fs-xs);
}

.clear-cred-btn {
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
</style>
