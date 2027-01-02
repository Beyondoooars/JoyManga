import { defineComponent, type PropType, type VNodeChild } from 'vue'

export const RenderVNode = defineComponent({
  name: 'JmRenderVNode',
  props: {
    content: {
      type: [String, Function] as PropType<string | (() => VNodeChild)>,
      default: undefined,
    },
  },
  setup(props) {
    return () => {
      if (typeof props.content === 'function') {
        return props.content()
      }
      return props.content ?? null
    }
  },
})
