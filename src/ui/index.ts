import type { App, Component } from 'vue'
import JmActionSheet from './JmActionSheet.vue'
import JmAlert from './JmAlert.vue'
import JmButton from './JmButton.vue'
import JmCheckbox from './JmCheckbox.vue'
import JmCheckboxGroup from './JmCheckboxGroup.vue'
import JmDialogProvider from './JmDialogProvider.vue'
import JmInput from './JmInput.vue'
import JmInputNumber from './JmInputNumber.vue'
import JmMessageProvider from './JmMessageProvider.vue'
import JmModal from './JmModal.vue'
import JmPopselect from './JmPopselect.vue'
import JmProgress from './JmProgress.vue'
import JmSegmented from './JmSegmented.vue'
import JmSelect from './JmSelect.vue'
import JmSlider from './JmSlider.vue'
import JmSpin from './JmSpin.vue'
import JmSwitch from './JmSwitch.vue'
import JmTag from './JmTag.vue'
import JmVirtualList from './JmVirtualList.vue'

export { useDialog } from './dialog.ts'
export { useMessage } from './message.ts'

export {
  JmActionSheet,
  JmAlert,
  JmButton,
  JmCheckbox,
  JmCheckboxGroup,
  JmDialogProvider,
  JmInput,
  JmInputNumber,
  JmMessageProvider,
  JmModal,
  JmPopselect,
  JmProgress,
  JmSegmented,
  JmSelect,
  JmSlider,
  JmSpin,
  JmSwitch,
  JmTag,
  JmVirtualList,
}

export type {
  ActionSheetOption,
  ButtonSize,
  ButtonType,
  ControlSize,
  DialogApi,
  DialogButtonProps,
  DialogOptions,
  DialogReactive,
  DialogType,
  InputInst,
  InputProps,
  JmInputInst,
  JmInputProps,
  JmProgressProps,
  JmVirtualListInst,
  JmVirtualListScrollOptions,
  MessageApi,
  MessageContent,
  MessageOptions,
  MessageReactive,
  MessageType,
  ProgressProps,
  ProgressStatus,
  SegmentedOption,
  SelectOption,
  SelectValue,
} from './types.ts'

const JM_UI_COMPONENTS = {
  JmActionSheet,
  JmAlert,
  JmButton,
  JmCheckbox,
  JmCheckboxGroup,
  JmDialogProvider,
  JmInput,
  JmInputNumber,
  JmMessageProvider,
  JmModal,
  JmPopselect,
  JmProgress,
  JmSegmented,
  JmSelect,
  JmSlider,
  JmSpin,
  JmSwitch,
  JmTag,
  JmVirtualList,
} as const

export function installJmUi(app: App): void {
  for (const [name, component] of Object.entries(JM_UI_COMPONENTS)) {
    app.component(name, component as unknown as Component)
  }
}
