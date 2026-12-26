<script setup lang="ts">
import AppContent from './AppContent.vue'
import { dateZhCN, zhCN, type GlobalThemeOverrides } from 'naive-ui'

// 与 src/styles.css 的设计令牌严格对齐：
// 品牌粉 (#FB7299) 负责选中/主操作；青蓝 (#00AEEC) 负责下载/进度；其余交互保持克制中性色。
const FONT_FAMILY =
  "'Google Sans', 'Microsoft YaHei', '微软雅黑', 'PingFang SC', 'HarmonyOS Sans SC', 'MiSans', 'Noto Sans CJK SC', 'Noto Sans SC', system-ui, -apple-system, sans-serif"

const themeOverrides: GlobalThemeOverrides = {
  common: {
    primaryColor: '#FB7299',
    primaryColorHover: '#FF8CB0',
    primaryColorPressed: '#E45B84',
    primaryColorSuppl: '#FFB2C9',
    infoColor: '#00AEEC',
    infoColorHover: '#33BDEC',
    infoColorPressed: '#009CD3',
    successColor: '#1F9D63',
    successColorHover: '#28B473',
    successColorPressed: '#198251',
    warningColor: '#D98300',
    warningColorHover: '#EB9412',
    warningColorPressed: '#B86E00',
    errorColor: '#DE3B3B',
    errorColorHover: '#EB5252',
    errorColorPressed: '#C22B2B',
    textColorBase: '#17181C',
    textColor1: '#17181C',
    textColor2: '#565C66',
    textColor3: '#8A9099',
    textColorDisabled: '#B3B8C0',
    placeholderColor: '#B3B8C0',
    bodyColor: '#F5F6F8',
    cardColor: '#FFFFFF',
    modalColor: '#FFFFFF',
    popoverColor: '#FFFFFF',
    tableColor: '#FFFFFF',
    borderColor: '#E8EAEE',
    dividerColor: '#F1F2F4',
    borderRadius: '12px',
    borderRadiusSmall: '10px',
    heightMedium: '44px',
    fontSizeMedium: '14px',
    fontFamily: FONT_FAMILY,
    fontFamilyMono: "'Google Sans', 'SF Mono', Menlo, Consolas, 'Liberation Mono', monospace",
  },
  Button: {
    colorPrimary: '#FB7299',
    colorHoverPrimary: '#FF8CB0',
    colorPressedPrimary: '#E45B84',
    colorFocusPrimary: '#FF8CB0',
    textColorPrimary: '#FFFFFF',
    textColorHoverPrimary: '#FFFFFF',
    textColorPressedPrimary: '#FFFFFF',
    colorSecondary: '#FFF0F5',
    colorHoverSecondary: '#FFE3EC',
    colorPressedSecondary: '#FFD6E3',
    textColorSecondary: '#D9557F',
    colorTertiary: '#F1F2F4',
    textColorTertiary: '#565C66',
    border: '1px solid #E8EAEE',
    borderHover: '1px solid #DDE0E5',
    borderFocus: '1px solid #FB7299',
    paddingSmall: '0 12px',
    paddingMedium: '0 18px',
    fontWeight: '600',
    heightSmall: '34px',
    heightMedium: '44px',
    heightLarge: '50px',
    borderRadiusSmall: '10px',
    borderRadiusMedium: '12px',
  },
  Input: {
    color: '#F1F2F4',
    colorFocus: '#FFFFFF',
    border: '1px solid transparent',
    borderHover: '1px solid #DDE0E5',
    borderFocus: '1px solid #FB7299',
    boxShadowFocus: '0 0 0 3px rgba(251, 114, 153, 0.14)',
    borderRadius: '12px',
    heightMedium: '44px',
    heightSmall: '36px',
    textColor: '#17181C',
    placeholderColor: '#B3B8C0',
    caretColor: '#FB7299',
  },
  Select: {
    peers: {
      InternalSelection: {
        color: '#F1F2F4',
        colorActive: '#FFFFFF',
        border: '1px solid transparent',
        borderHover: '1px solid #DDE0E5',
        borderActive: '1px solid #FB7299',
        borderFocus: '1px solid #FB7299',
        boxShadowActive: '0 0 0 3px rgba(251, 114, 153, 0.14)',
        boxShadowFocus: '0 0 0 3px rgba(251, 114, 153, 0.14)',
        borderRadius: '12px',
        heightMedium: '44px',
        heightSmall: '34px',
        textColor: '#17181C',
        placeholderColor: '#B3B8C0',
        arrowColor: '#8A9099',
      },
      InternalSelectMenu: {
        borderRadius: '14px',
        optionTextColorActive: '#FB7299',
        optionColorPending: 'rgba(251, 114, 153, 0.08)',
        optionColorActive: 'rgba(251, 114, 153, 0.12)',
        optionHeightMedium: '42px',
        optionHeightSmall: '36px',
      },
    },
  },
  Radio: {
    buttonColorActive: '#FB7299',
    buttonTextColorActive: '#FFFFFF',
    buttonBorderColorActive: '#FB7299',
  },
  Checkbox: {
    colorChecked: '#FB7299',
    borderChecked: '1px solid #FB7299',
    borderFocus: '1px solid #FB7299',
    boxShadowFocus: '0 0 0 3px rgba(251, 114, 153, 0.16)',
    sizeMedium: '20px',
    borderRadius: '6px',
  },
  Switch: {
    railColorActive: '#FB7299',
    railColor: '#DDE0E5',
    buttonColor: '#FFFFFF',
    boxShadowFocus: '0 0 0 3px rgba(251, 114, 153, 0.16)',
  },
  Slider: {
    fillColor: '#FB7299',
    fillColorHover: '#FF8CB0',
    railColor: '#EDEFF2',
    railColorHover: '#E4E7EB',
    handleColor: '#FFFFFF',
    handleBoxShadow: '0 1px 4px rgba(23, 24, 28, 0.24)',
  },
  Progress: {
    fillColor: '#00AEEC',
    railColor: '#EFF1F4',
    textColorLineInner: '#17181C',
  },
  Tabs: {
    tabFontWeightActive: '700',
    tabTextColorActiveLine: '#FB7299',
    tabTextColorHoverLine: '#FF8CB0',
    tabTextColorLine: '#565C66',
    barColor: '#FB7299',
    tabPaddingMediumLine: '12px 0',
  },
  Pagination: {
    itemColorActive: '#FB7299',
    itemColorActiveHover: '#FF8CB0',
    itemColorHover: 'rgba(251, 114, 153, 0.1)',
    itemTextColorActive: '#FFFFFF',
    itemTextColorHover: '#FB7299',
    itemBorderRadius: '10px',
  },
  Dropdown: {
    borderRadius: '14px',
    padding: '6px 4px',
    color: '#FFFFFF',
    optionColorHover: 'rgba(251, 114, 153, 0.08)',
    optionTextColorHover: '#FB7299',
    optionHeightMedium: '42px',
    optionFontSizeMedium: '14px',
  },
  Popover: {
    borderRadius: '12px',
    color: '#FFFFFF',
    textColor: '#17181C',
    boxShadow: '0 10px 30px rgba(15, 17, 21, 0.12)',
  },
  Tooltip: {
    borderRadius: '10px',
    color: '#1E2025',
    textColor: '#ECEEF2',
    padding: '6px 10px',
  },
  Empty: {
    textColor: '#8A9099',
    iconColor: '#B3B8C0',
  },
  Card: {
    color: '#FFFFFF',
    borderRadius: '16px',
    borderColor: '#E8EAEE',
  },
  Modal: {
    borderRadius: '20px',
    boxShadow: '0 16px 48px rgba(15, 17, 21, 0.16)',
  },
  Dialog: {
    borderRadius: '20px',
    padding: '20px',
    titleFontSize: '17px',
    titleFontWeight: '700',
    boxShadow: '0 16px 48px rgba(15, 17, 21, 0.16)',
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
    color: '#FFFFFF',
    colorInfo: '#FFFFFF',
    colorSuccess: '#FFFFFF',
    colorWarning: '#FFFFFF',
    colorError: '#FFFFFF',
    colorLoading: '#FFFFFF',
    textColor: '#17181C',
    textColorInfo: '#17181C',
    textColorSuccess: '#17181C',
    textColorWarning: '#17181C',
    textColorError: '#17181C',
    textColorLoading: '#17181C',
    boxShadow: '0 10px 28px rgba(15, 17, 21, 0.12), 0 0 0 1px rgba(23, 24, 28, 0.06)',
  },
  Notification: {
    borderRadius: '16px',
    boxShadow: '0 12px 36px rgba(15, 17, 21, 0.14), 0 0 0 1px rgba(23, 24, 28, 0.06)',
  },
}
</script>

<template>
  <n-config-provider :locale="zhCN" :date-locale="dateZhCN" :theme-overrides="themeOverrides">
    <n-modal-provider>
      <n-dialog-provider>
        <n-notification-provider placement="bottom-right" :max="3">
          <n-message-provider>
            <app-content />
          </n-message-provider>
        </n-notification-provider>
      </n-dialog-provider>
    </n-modal-provider>
  </n-config-provider>
</template>
