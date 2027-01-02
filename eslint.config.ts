import globals from 'globals'
import pluginJs from '@eslint/js'
import tseslint from 'typescript-eslint'
import pluginVue from 'eslint-plugin-vue'
import type { Linter } from 'eslint'

const config: Linter.Config[] = [
  {
    ignores: [
      'dist/**',
      'dist-apk/**',
      'cache/**',
      'agent_cache/**',
      'src-tauri/target/**',
      'src-tauri/gen/**',
      'src/bindings.ts',
    ],
  },
  {
    files: ['src/**/*.{ts,vue}', 'tests/ui.ts'],
    languageOptions: { globals: globals.browser },
  },
  {
    files: ['tests/mock-sw.js'],
    languageOptions: { globals: { ...globals.browser, ...globals.serviceworker } },
  },
  {
    files: ['scripts/**/*.ts', 'eslint.config.ts', 'vite.config.ts'],
    languageOptions: { globals: globals.node },
  },
  {
    files: ['tests/**/*.test.ts'],
    languageOptions: { globals: { ...globals.node, ...globals.browser } },
  },
  pluginJs.configs.recommended,
  ...(tseslint.configs.recommended as Linter.Config[]),
  ...(pluginVue.configs['flat/essential'] as Linter.Config[]),
  {
    files: ['**/*.vue'],
    languageOptions: {
      parserOptions: {
        parser: tseslint.parser,
      },
    },
  },
]

export default config
