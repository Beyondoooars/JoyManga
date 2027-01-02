import type { ComputedRef, InjectionKey, InputHTMLAttributes, TextareaHTMLAttributes, VNodeChild } from 'vue'
import type { IconName } from '../icons/iconData.ts'

export type ButtonType = 'default' | 'primary' | 'info' | 'success' | 'warning' | 'error'
export type ButtonSize = 'tiny' | 'small' | 'medium' | 'large'
export type ControlSize = 'tiny' | 'small' | 'medium' | 'large'

export type MessageType = 'info' | 'success' | 'warning' | 'error' | 'loading'
export type MessageContent = string | (() => VNodeChild)

export interface MessageOptions {
  duration?: number
  closable?: boolean
}

export interface MessageReactive {
  content: MessageContent
  type: MessageType
  destroy: () => void
}

export interface MessageApi {
  create: (content: MessageContent, options?: MessageOptions & { type?: MessageType }) => MessageReactive
  info: (content: MessageContent, options?: MessageOptions) => MessageReactive
  success: (content: MessageContent, options?: MessageOptions) => MessageReactive
  warning: (content: MessageContent, options?: MessageOptions) => MessageReactive
  error: (content: MessageContent, options?: MessageOptions) => MessageReactive
  loading: (content: MessageContent, options?: MessageOptions) => MessageReactive
  destroyAll: () => void
}

export type DialogType = 'default' | 'info' | 'success' | 'warning' | 'error'

export interface DialogButtonProps {
  type?: ButtonType
  secondary?: boolean
  tertiary?: boolean
  quaternary?: boolean
  disabled?: boolean
}

export interface DialogReactive {
  destroy: () => void
  loading?: boolean
}

export interface DialogOptions {
  type?: DialogType
  title?: string | (() => VNodeChild)
  content?: string | (() => VNodeChild)
  positiveText?: string
  negativeText?: string
  positiveButtonProps?: DialogButtonProps
  negativeButtonProps?: DialogButtonProps
  closable?: boolean
  maskClosable?: boolean
  closeOnEsc?: boolean
  showIcon?: boolean
  onPositiveClick?: (e: MouseEvent) => boolean | void | Promise<boolean | void>
  onNegativeClick?: (e: MouseEvent) => boolean | void
  onClose?: () => boolean | void
  onMaskClick?: (e: MouseEvent) => boolean | void
  onEsc?: () => boolean | void
  onAfterLeave?: () => void
}

export interface DialogApi {
  create: (options: DialogOptions) => DialogReactive
  info: (options: DialogOptions) => DialogReactive
  success: (options: DialogOptions) => DialogReactive
  warning: (options: DialogOptions) => DialogReactive
  error: (options: DialogOptions) => DialogReactive
  destroyAll: () => void
}

export type SelectValue = string | number

export interface SelectOption<V extends SelectValue = SelectValue> {
  label: string
  value: V
  disabled?: boolean
}

export interface SegmentedOption<V extends SelectValue = SelectValue> {
  label: string
  value: V
  disabled?: boolean
}

export interface ActionSheetOption {
  key: string
  label: string
  icon?: IconName | (() => VNodeChild)
  danger?: boolean
  disabled?: boolean
}

export interface JmInputProps {
  value?: string | null
  type?: 'text' | 'password' | 'textarea'
  placeholder?: string
  disabled?: boolean
  readonly?: boolean
  clearable?: boolean
  showPasswordOn?: 'click' | 'mousedown'
  maxlength?: number
  rows?: number
  autosize?: boolean | { minRows?: number; maxRows?: number }
  size?: ControlSize
  ariaLabel?: string
  inputProps?: InputHTMLAttributes & TextareaHTMLAttributes
}

export interface JmInputInst {
  focus: () => void
  blur: () => void
  select: () => void
  inputElRef: HTMLInputElement | HTMLTextAreaElement | null
}

export type InputProps = JmInputProps
export type InputInst = JmInputInst

export type ProgressStatus = 'default' | 'info' | 'success' | 'warning' | 'error'

export interface JmProgressProps {
  percentage?: number
  status?: ProgressStatus
  processing?: boolean
  showIndicator?: boolean
  height?: number
}

export type ProgressProps = JmProgressProps

export interface JmVirtualListScrollOptions {
  top?: number
  index?: number
  behavior?: ScrollBehavior
}

export interface JmVirtualListInst {
  scrollTo: (options: JmVirtualListScrollOptions | number) => void
}

export interface CheckboxGroupContext {
  valueSet: ComputedRef<Set<string | number>>
  disabled: ComputedRef<boolean>
  toggleValue: (val: string | number, checked: boolean) => void
}

export const JM_MESSAGE_KEY: InjectionKey<MessageApi> = Symbol('JmMessageApi')
export const JM_DIALOG_KEY: InjectionKey<DialogApi> = Symbol('JmDialogApi')
export const JM_CHECKBOX_GROUP_KEY: InjectionKey<CheckboxGroupContext> = Symbol('JmCheckboxGroup')
