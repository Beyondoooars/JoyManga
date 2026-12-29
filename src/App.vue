<script setup lang="ts">
import { computed } from 'vue'
import AppContent from './AppContent.vue'
import { darkTheme, dateZhCN, zhCN, type GlobalThemeOverrides } from 'naive-ui'
import { useTheme } from './composables/useTheme.ts'
import { useLayoutTier } from './composables/useLayoutTier.ts'

// 与 src/styles.css 严格对齐：全站唯一双色号樱粉 (#FB7299) + 晴蓝 (#00AEEC) 加中性灰阶。
const FONT_FAMILY =
  "'Google Sans', 'PingFang SC', 'HarmonyOS Sans SC', 'MiSans', 'Microsoft YaHei', '微软雅黑', 'Noto Sans CJK SC', 'Noto Sans SC', system-ui, -apple-system, sans-serif"
const FONT_FAMILY_MONO = "'Google Sans', 'SF Mono', Menlo, Consolas, 'Liberation Mono', monospace"

const { isDark } = useTheme()
const { isTablet } = useLayoutTier()

const naiveTheme = computed(() => (isDark.value ? darkTheme : null))

const themeOverrides = computed<GlobalThemeOverrides>(() => {
  const dark = isDark.value
  const tablet = isTablet.value
  const hSmall = tablet ? '36px' : '32px'
  const hMedium = tablet ? '44px' : '38px'
  const hLarge = tablet ? '48px' : '42px'
  const fsMedium = tablet ? '15px' : '14px'

  const bg = dark ? '#121316' : '#F4F5F7'
  const surface = dark ? '#1A1C21' : '#FFFFFF'
  const elevated = dark ? '#23262D' : '#FFFFFF'
  const sunken = dark ? '#2B2F38' : '#EEF0F3'
  const line = dark ? '#2C303A' : '#E5E7EC'
  const lineStrong = dark ? '#3B404D' : '#D5D9E0'
  const text1 = dark ? '#ECEEF2' : '#17181C'
  const text2 = dark ? '#A3A9B5' : '#525863'
  const text3 = dark ? '#767C89' : '#7A818D'
  const text4 = dark ? '#555B66' : '#A6ACB6'
  const brandSoft = dark ? 'rgba(251, 114, 153, 0.16)' : 'rgba(251, 114, 153, 0.12)'
  const brandTint = dark ? 'rgba(251, 114, 153, 0.24)' : 'rgba(251, 114, 153, 0.18)'
  const shadowFloat = dark ? '0 14px 36px rgba(0, 0, 0, 0.48)' : '0 10px 30px rgba(15, 17, 21, 0.12)'
  const shadowModal = dark ? '0 20px 56px rgba(0, 0, 0, 0.58)' : '0 16px 48px rgba(15, 17, 21, 0.16)'

  return {
    common: {
      primaryColor: '#FB7299',
      primaryColorHover: '#FB7299',
      primaryColorPressed: '#FB7299',
      primaryColorSuppl: '#FB7299',
      infoColor: '#00AEEC',
      infoColorHover: '#00AEEC',
      infoColorPressed: '#00AEEC',
      infoColorSuppl: '#00AEEC',
      successColor: '#00AEEC',
      successColorHover: '#00AEEC',
      successColorPressed: '#00AEEC',
      successColorSuppl: '#00AEEC',
      warningColor: '#FB7299',
      warningColorHover: '#FB7299',
      warningColorPressed: '#FB7299',
      warningColorSuppl: '#FB7299',
      errorColor: '#FB7299',
      errorColorHover: '#FB7299',
      errorColorPressed: '#FB7299',
      errorColorSuppl: '#FB7299',
      textColorBase: text1,
      textColor1: text1,
      textColor2: text2,
      textColor3: text3,
      textColorDisabled: text4,
      placeholderColor: text4,
      bodyColor: bg,
      cardColor: surface,
      modalColor: elevated,
      popoverColor: elevated,
      tableColor: surface,
      borderColor: line,
      dividerColor: line,
      borderRadius: '12px',
      borderRadiusSmall: '10px',
      heightSmall: hSmall,
      heightMedium: hMedium,
      heightLarge: hLarge,
      fontSizeMedium: fsMedium,
      fontFamily: FONT_FAMILY,
      fontFamilyMono: FONT_FAMILY_MONO,
    },
    Button: {
      colorPrimary: '#FB7299',
      colorHoverPrimary: '#FB7299',
      colorPressedPrimary: '#FB7299',
      colorFocusPrimary: '#FB7299',
      textColorPrimary: '#FFFFFF',
      textColorHoverPrimary: '#FFFFFF',
      textColorPressedPrimary: '#FFFFFF',
      textColorFocusPrimary: '#FFFFFF',
      colorSecondary: brandSoft,
      colorHoverSecondary: brandTint,
      colorPressedSecondary: brandTint,
      textColorSecondary: '#FB7299',
      colorTertiary: sunken,
      textColorTertiary: text2,
      border: `1px solid ${line}`,
      borderHover: `1px solid ${lineStrong}`,
      borderFocus: '1px solid #FB7299',
      paddingSmall: '0 12px',
      paddingMedium: tablet ? '0 18px' : '0 14px',
      fontWeight: '600',
      heightSmall: hSmall,
      heightMedium: hMedium,
      heightLarge: hLarge,
      borderRadiusSmall: '10px',
      borderRadiusMedium: '12px',
    },
    Input: {
      color: sunken,
      colorFocus: surface,
      border: '1px solid transparent',
      borderHover: `1px solid ${lineStrong}`,
      borderFocus: '1px solid #FB7299',
      boxShadowFocus: '0 0 0 3px rgba(251, 114, 153, 0.16)',
      borderRadius: '12px',
      heightMedium: hMedium,
      heightSmall: hSmall,
      textColor: text1,
      placeholderColor: text4,
      caretColor: '#FB7299',
    },
    Select: {
      peers: {
        InternalSelection: {
          color: sunken,
          colorActive: surface,
          border: '1px solid transparent',
          borderHover: `1px solid ${lineStrong}`,
          borderActive: '1px solid #FB7299',
          borderFocus: '1px solid #FB7299',
          boxShadowActive: '0 0 0 3px rgba(251, 114, 153, 0.16)',
          boxShadowFocus: '0 0 0 3px rgba(251, 114, 153, 0.16)',
          borderRadius: '12px',
          heightMedium: hMedium,
          heightSmall: hSmall,
          textColor: text1,
          placeholderColor: text4,
          arrowColor: text3,
        },
        InternalSelectMenu: {
          color: elevated,
          borderRadius: '14px',
          optionTextColor: text1,
          optionTextColorActive: '#FB7299',
          optionColorPending: brandSoft,
          optionColorActive: brandSoft,
          optionHeightMedium: tablet ? '42px' : '38px',
          optionHeightSmall: '34px',
        },
      },
    },
    Checkbox: {
      colorChecked: '#FB7299',
      borderChecked: '1px solid #FB7299',
      borderFocus: '1px solid #FB7299',
      boxShadowFocus: '0 0 0 3px rgba(251, 114, 153, 0.16)',
      sizeMedium: tablet ? '20px' : '18px',
      borderRadius: '6px',
    },
    Switch: {
      railColorActive: '#FB7299',
      railColor: lineStrong,
      buttonColor: '#FFFFFF',
      boxShadowFocus: '0 0 0 3px rgba(251, 114, 153, 0.16)',
    },
    Slider: {
      fillColor: '#FB7299',
      fillColorHover: '#FB7299',
      railColor: sunken,
      railColorHover: lineStrong,
      handleColor: '#FFFFFF',
      handleBoxShadow: '0 1px 4px rgba(15, 17, 21, 0.28)',
    },
    Progress: {
      fillColor: '#00AEEC',
      railColor: sunken,
      textColorLineInner: text1,
    },
    Dropdown: {
      borderRadius: '14px',
      padding: '6px 4px',
      color: elevated,
      optionTextColor: text1,
      optionColorHover: brandSoft,
      optionTextColorHover: '#FB7299',
      optionHeightMedium: tablet ? '42px' : '38px',
      optionFontSizeMedium: fsMedium,
      boxShadow: shadowFloat,
    },
    Popover: {
      borderRadius: '12px',
      color: elevated,
      textColor: text1,
      boxShadow: shadowFloat,
    },
    Tooltip: {
      borderRadius: '10px',
      color: dark ? '#23262D' : '#17181C',
      textColor: '#ECEEF2',
      padding: '6px 10px',
    },
    Modal: {
      color: elevated,
      textColor: text1,
      borderRadius: '20px',
      boxShadow: shadowModal,
    },
    Dialog: {
      color: elevated,
      textColor: text1,
      titleTextColor: text1,
      borderRadius: '20px',
      padding: '20px',
      titleFontSize: tablet ? '18px' : '16px',
      titleFontWeight: '700',
      boxShadow: shadowModal,
    },
    Tag: {
      borderRadius: '8px',
    },
    Alert: {
      borderRadius: '12px',
    },
    Message: {
      borderRadius: '999px',
      padding: '10px 18px',
      color: elevated,
      colorInfo: elevated,
      colorSuccess: elevated,
      colorWarning: elevated,
      colorError: elevated,
      colorLoading: elevated,
      textColor: text1,
      textColorInfo: text1,
      textColorSuccess: text1,
      textColorWarning: text1,
      textColorError: text1,
      textColorLoading: text1,
      iconColor: '#00AEEC',
      iconColorInfo: '#00AEEC',
      iconColorSuccess: '#00AEEC',
      iconColorWarning: '#FB7299',
      iconColorError: '#FB7299',
      iconColorLoading: '#FB7299',
      boxShadow: dark
        ? '0 12px 30px rgba(0, 0, 0, 0.45), 0 0 0 1px rgba(255, 255, 255, 0.08)'
        : '0 10px 28px rgba(15, 17, 21, 0.12), 0 0 0 1px rgba(23, 24, 28, 0.06)',
    },
  }
})
</script>

<template>
  <n-config-provider :theme="naiveTheme" :locale="zhCN" :date-locale="dateZhCN" :theme-overrides="themeOverrides">
    <n-dialog-provider>
      <n-message-provider>
        <app-content />
      </n-message-provider>
    </n-dialog-provider>
  </n-config-provider>
</template>
