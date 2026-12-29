# JoyManga 项目协作指南

JoyManga 面向 Android 7.0 及以上的 64 位 ARM 设备。用户功能以 [README](README.md) 为准。模块归属、数据格式、技术栈取舍及功能验收见[项目架构与开发指南](docs/designs/项目架构与开发指南1229.md)。

## 找到修改入口

| 要改的行为 | 从这里跟踪 |
| --- | --- |
| 页面、导航、书签、任务列表 | `src/panes/` 或 `src/dialogs/` → `src/store.ts` 组合的状态模块。应用启动、订阅与退出清理由 `useAppBootstrap` 协调。 |
| 新增或修改 IPC | `src-tauri/src/commands/` → `src-tauri/src/lib.rs` 的命令与事件注册 → `pnpm gen:bindings`。提交生成的 `src/bindings.ts`。 |
| 下载、暂停、恢复与归档 | `download_manager`、`download_queue`、`archive_intents`、`archive_finalize`。从命令追到任务、磁盘提交和 UI 事件。 |
| 登录与凭据保险箱 | `credential_cipher`、`credential_vault`、`commands/credential_commands` → `AccountPane`、`useAppBootstrap`。前端与 `config.json` 严禁存明文密码。 |
| 导入、扫描、标签、移除与阅读 | `commands/library_features`、`commands/library_commands`、`library_catalog`、`commands/reader_commands`、`LibraryTagsDialog`。同一测试样本应能从书库卡片和系统文件管理器打开。 |
| 权限、SAF、外部打开、通知、网络状态 | `src-tauri/gen/android/app/src/main/java/com/joymanga/app/` 的 Kotlin 源码已纳入版本控制。修改桥接时同步核查 TypeScript 调用侧及生命周期。 |

## 保护现有数据

- 书库根目录属于任务身份的一部分。核查运行中、暂停后继续和重启恢复三个入口。发布扫描结果时核对根目录和该次扫描的有效期。
- 替换归档前验证作品和章节身份，关闭写句柄，按路径协调阅读句柄与替换。同一本的新文件提交成功后，才清理身份匹配的旧章节。
- 单话 CBZ、整本 CBZ、散图、导入记录及阅读进度均有现存用户。涉及其格式时，分别验证旧数据读取、重复执行和中断后的恢复。测试使用独立样本。
- 配置、队列、书库目录和 WebView 阅读状态分别管理。备份、诊断与日志外发须经过各自的导出入口。提交前检查暂存区中的构建文件、签名材料和本机记录。

## 检查、本地打包与发布

1. 安装锁定依赖 `pnpm install --frozen-lockfile`。运行改动所涉测试，再运行 `pnpm check`。Rust 条件编译和 Kotlin 桥接变更还须验证 Android 目标及 APK。
2. IPC 的命令、事件或返回结构变动后执行 `pnpm gen:bindings`，检查生成差异并运行对应的前端行为测试。测试导入时同时覆盖新文件、重复打开及损坏文件。
3. 每次更新代码后，直接在本地完成打包与校验（已配置 `.env.release.local` 正式签名凭据时执行 `pnpm pack:local`，未配置正式签名密码时执行 `pnpm pack:local:test`），核验候选 APK 的包名、签名、版本、`arm64-v8a` ABI、16 KB ZIP 对齐和每个原生库的 16 KB ELF 对齐。对 Android 运行结果记录版本、ABI、WebView、页大小和测试入口。
4. 仓库采用单一 `main` 主干工作流，不在本地或远端保留冗余开发分支，也不使用云端 Android 构建。代码修改并完成本地检查与打包验收后，默认仅在本地 `main` 提交，**未经用户明确指令不自动推送 GitHub、不自动发布 Release**。
5. 当用户明确要求推送代码时，执行 `pnpm push:main` 推送至 `origin/main`；当用户明确要求发布新版本时，按 [README](README.md#本地打包与版本发布流程) 执行 `pnpm release:local -- <patch|minor|major|X.Y.Z>`，在本地完成版本递增、签名编译验包、自动生成更新简介与 Commit 记录、原子推送 `main` 与标签并公开 GitHub Release。核对版本提交、标签、Release 作者与附件上传者（均为 `Beyondoooars`）及 APK SHA-256 后回报发布链接；不得改写或覆盖历史标签与已发布 Release。
