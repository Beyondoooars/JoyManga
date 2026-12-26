// Chromium 87–92 WebView 尚未内置 ES2022 Object.hasOwn（pinia@4.1.0 运行时依赖）
const objectCtor = Object as typeof Object & {
  hasOwn?: (target: object, key: PropertyKey) => boolean
}

if (typeof objectCtor.hasOwn !== 'function') {
  objectCtor.hasOwn = (target: object, key: PropertyKey): boolean =>
    Object.prototype.hasOwnProperty.call(Object(target), key)
}

export {}
