# JoyManga 项目协作指南

JoyManga 面向 Android 7.0 及以上的 64 位 ARM 设备。用户功能以 [README](README.md) 为准。模块归属、数据格式、技术栈取舍及功能验收见[项目架构与开发指南](docs/designs/项目架构与开发指南1203.md)。

## 找到修改入口

| 要改的行为 | 从这里跟踪 |
| --- | --- |
| 页面、导航、书签、任务列表 | `src/panes/` 或 `src/dialogs/` → `src/store.ts` 组合的状态模块。应用启动、订阅与退出清理由 `useAppBootstrap` 协调。 |
| 新增或修改 IPC | `src-tauri/src/commands/` → `src-tauri/src/lib.rs` 的命令与事件注册 → `pnpm gen:bindings`。提交生成的 `src/bindings.ts`。 |
| 下载、暂停、恢复与归档 | `download_manager`、`download_queue`、`archive_intents`、`archive_finalize`。从命令追到任务、磁盘提交和 UI 事件。 |
| 导入、扫描、移除与阅读 | `commands/library_features`、`commands/library_commands`、`library_catalog`、`commands/reader_commands`。同一测试样本应能从书库卡片和系统文件管理器打开。 |
| 权限、SAF、外部打开、通知、网络状态 | `src-tauri/gen/android/app/src/main/java/com/joymanga/app/` 的 Kotlin 源码已纳入版本控制。修改桥接时同步核查 TypeScript 调用侧及生命周期。 |

## 保护现有数据

- 书库根目录属于任务身份的一部分。核查运行中、暂停后继续和重启恢复三个入口。发布扫描结果时核对根目录和该次扫描的有效期。
- 替换归档前验证作品和章节身份，关闭写句柄，按路径协调阅读句柄与替换。同一本的新文件提交成功后，才清理身份匹配的旧章节。
- 单话 CBZ、整本 CBZ、散图、导入记录及阅读进度均有现存用户。涉及其格式时，分别验证旧数据读取、重复执行和中断后的恢复。测试使用独立样本。
- 配置、队列、书库目录和 WebView 阅读状态分别管理。备份、诊断与日志外发须经过各自的导出入口。提交前检查暂存区中的构建文件、签名材料和本机记录。

## 检查与发布

1. 安装锁定依赖 `pnpm install --frozen-lockfile`。运行改动所涉测试，再运行 `pnpm check`。Rust 条件编译和 Kotlin 桥接变更还须验证 Android 目标及 APK。
2. IPC 的命令、事件或返回结构变动后执行 `pnpm gen:bindings`，检查生成差异并运行对应的前端行为测试。测试导入时同时覆盖新文件、重复打开及损坏文件。
3. 对 Android 运行结果记录版本、ABI、WebView、页大小和测试入口。检查候选 APK 的包名、签名、版本、ABI、ZIP 对齐和每个原生库的 ELF 对齐。
4. 用户委托实施代码改动时，默认交付到正式 Release。同步相关文档，提交本次改动并推送开发分支，核对远端提交后创建或复用 PR。需要同签名候选 APK 时，可在开发分支手动运行 Android Build，或使用 `agent/**`、`milestone/**` 分支工作流。
5. 最终提交通过 PR 公共检查和相应验收后，自动合入 `main`。跟踪主分支发布工作流至完成，核对标签、版本提交、Release 作者和附件上传者，下载正式 APK 核验签名与 SHA-256，再回报发布链接。用户明确限定为只读审阅、指定阶段或暂缓发布时，按当次指示执行。
