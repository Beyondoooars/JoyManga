# JoyManga

<p align="center">
  <img src="src/assets/icon.png" width="96" height="96" alt="JoyManga Logo" />
</p>

<p align="center">
  <strong>基于 Tauri v2 + Rust + Vue 3 的 Android 漫画下载、CBZ 书库管理与离线阅读客户端</strong>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Version-v0.4.3-ff69b4.svg" alt="Version 0.4.3" />
  <img src="https://img.shields.io/badge/Platform-Android%20(arm64--v8a)-0969da.svg" alt="Platform Android" />
  <img src="https://img.shields.io/badge/Core-Rust%20%2B%20Tauri%20v2-ea580c.svg" alt="Tauri v2" />
  <img src="https://img.shields.io/badge/Frontend-Vue%203%20%2B%20TypeScript-10b981.svg" alt="Vue 3" />
</p>

---

## 简介

**JoyManga** 是一款面向 64 位 Android 设备（`arm64-v8a`，Android 7.0+）的开源漫画下载与离线阅读应用。

- **后端核心**：基于 Rust 与 Tokio 异步运行时，负责章节并发抓取、切片图像反混淆还原、整本 CBZ 归档打包与本地书库索引维护。
- **前端界面**：基于 Vue 3、Pinia、自研移动端 UI 原语（`src/ui/`）与原生 CSS（Design Tokens），围绕手机与平板触控交互设计。
- **原生集成**：通过 Kotlin 原生桥接处理 Android 前台下载服务、公共存储（`Download/JoyManga`）读写、SAF 导入导出、系统网络/VPN 监测及版本更新检测。

---

## 主要功能

### 浏览、搜索与账号

- **简繁双变体搜索与筛选**：内置 OpenCC 简繁词典，搜索时自动补全繁简体变体并合并去重结果，支持按语言/标签二次过滤；每次搜索完成退出后自动清空搜索框，便于立即开始下一轮检索。
- **每周必看与详情页**：按期数与分类浏览每周推荐作品，支持查看详情与按话选择下载。
- **账号、收藏与签到**：支持账号登录、记住密码（本地静默加密存储，不暴露于备份与诊断日志）、云端收藏同步（含多文件夹查看与批量下载收藏）及每日签到日历统计。

### 下载与网络调度

- **并行反混淆与双层并发**：使用 Rayon + Rust `image` 并行重组混淆切片；支持设置章节并发数与单话图片并发数（所有章节共用图片总并发上限）。
- **任务队列落盘与断点续传**：下载进度、阶段状态与失败明细实时写入本地日志/状态文件，应用重启或异常中断后可恢复未完成任务，支持按任务暂停、继续、重试失败与批量取消。
- **多线路测速与自动容灾**：API 默认启用动态域名池自动优选，支持随时手动刷新线路池、连接诊断与自定义域名；图片 CDN 支持无样本一键测速吞吐量选用最快线路，并在单条 CDN 抖动时自动切换备用图片线路补救单页。
- **代理管理与网络状态感知**：支持直连（跟随系统 VPN）、手动 HTTP 代理与 SOCKS5 代理（`socks5h` 远端解析），可按需控制开启系统 VPN 时是否自动跳过手动代理；启用软件内代理时在线封面自动经本地协议与磁盘缓存代理加载。Wi-Fi 与移动数据切换时自动重置网络状态，开启「仅 Wi-Fi 下载」后在计费网络下自动暂停。
- **按作品查看传输**　传输页显示当前书库的任务。点作品展开章节，点失败数定位需要补全的章节。切换书库后，原书库中未完成的任务会保留，切回原目录即可管理。

### 本地书库与整本 CBZ 归档

- **自动整本合并**　下载完成后会将已下载章节整理为整本 `.cbz`。也可以在书库卡片菜单中整理旧的分话目录。合并时会核对作品、章节编号与实际分话目录，发现缺话或身份冲突时保留原包。
- **第三方阅读器兼容**：CBZ 采用标准 ZIP 容器以 `STORE`（无压缩）写入图片，并在根目录嵌入包含标题、作者、标签与话数信息的 `ComicInfo.xml`，兼容 Tachiyomi、Mihon、Kavita、Komga 等客户端与服务器。
- **自定义书库标签**　可以给单本或多本漫画添加标签，按标签筛选或搜索。新标签有樱粉、晴蓝和岩灰三色。旧标签会使用相近配色显示，仅改名时保留原始颜色记录。标签与关联关系按书库目录独立存储，随备份导出和恢复。
- **文件夹导入**　在「设置 → 下载与存储」中导入漫画或文件夹。所选目录中的散图归为一本书，顶层图片排在最前，每个含图片的子目录单独成话，最多支持 10 层子目录。目录里的 CBZ 分别入库。遇到损坏的图片会报告文件名，其他正常作品仍可导入。
- **系统打开**　在文件管理器中选择「用 JoyManga 打开」即可阅读 CBZ，再次打开时优先回到上次的章节与页码。首次启动时若跳过存储引导，可点「选择位置」或在「下载与存储」中更改位置，选好后将继续打开等待中的文件。
- **备份还原与诊断包导出**：支持导出或恢复配置、任务队列、自定义书库标签与本地阅读进度/书签，以及一键生成脱敏后的诊断日志包以便排查问题。

### 离线阅读器

- **单页与滚动双模式**：直接读取本地 CBZ 或目录；单页模式提供「适合宽度 / 适合高度 / 适合屏幕 / 原始尺寸」四种适配，支持双击 2 倍放大、双指捏合缩放（最高 5 倍）及放大状态下单指拖拽平移；上下滚动模式对屏幕窗口外的页面按比例占位并卸载图片，控制长章节内存占用。
- **操控与快捷翻页**：支持点击翻页热区、左右滑动（随日漫右往左 / 从左往右设置联动）、Android 音量键翻页与外接键盘方向键、`A`/`D`、空格及 `Esc`。
- **阅读进度与书签**：自动防抖保存每部漫画的当前章节与页码，章末支持衔接上一话/下一话，可随时添加、查看并跳转到指定页书签。
- **阅读设置与缩略图**　阅读方式按书保存，可选择从右往左、从左往右、上下滚动或跟随全局。阅读器内切换的图片适配只影响本次阅读，屏幕常亮设置对所有漫画生效。点底部页码浏览本章缩略图，再点目标页面即可跳转。

### Android 专项支持

- **默认公共存储目录**：优先使用系统公共目录 `Download/JoyManga`（在权限允许的系统版本下），卸载重装不会删除已下载的漫画；也支持随时切换回应用专用目录。
- **16 KB 页对齐与固化签名**：构建针对 `arm64-v8a` 启用 NDK `29.0.14206865` 16 KB 页对齐；官方发布包使用固定证书在本机完成签名与校验，新版可直接覆盖安装在同签名旧版上。
- **版本更新检查**：定期或手动检查 GitHub Releases 新版本，发现新版后一键跳转系统浏览器下载安装。

---

## 下载与安装

请前往 [GitHub Releases](https://github.com/Beyondoooars/JoyManga/releases) 下载最新版本：

| 平台        | 安装包                   | 系统要求与说明                                                    |
| :---------- | :----------------------- | :---------------------------------------------------------------- |
| **Android** | `joymanga-arm64-v8a.apk` | Android 7.0+ 64 位设备（`arm64-v8a`），同源发布版支持直接覆盖更新 |

---

应用界面使用系统 WebView，前端按 Chromium 87 构建。在旧设备上排查白屏或文件选择问题时，请同时记录 Android 和 Android System WebView 的版本。

## 常见问题

<details>
<summary><strong>安装新版时提示「软件包冲突 / 签名不一致」怎么办？</strong></summary>

- 本仓库自 `v0.3.30` 起切换为维护者本机固化签名证书；若手机上安装的是 `v0.3.29` 及更早版本、旧测试包或第三方重打包版本，升级时请先在【设置 → 数据与关于 → 导出备份】导出记录、卸载旧版后再安装新版，此后版本即可直接覆盖升级。
- 下载在系统公共目录 `Download/JoyManga` 中的漫画文件不会随卸载被删除。

</details>

<details>
<summary><strong>封面或章节图片加载慢、频繁失败怎么排查？</strong></summary>

1. 进入应用【设置】→【网络与线路】，可直接点击「测速全部图片线路」（无需预先加载出在线漫画）查看各线路实际吞吐量并选用最快线路，也可点击「刷新线路池」更新动态接口域名。
2. 可使用底部「检查连接」逐项排查接口、图片与域名状态；若需在社区反馈，可到【设置】→【数据与关于】导出脱敏诊断包。
3. 切换或开启系统 VPN 后建议重新测速；应用支持 HTTP 与 SOCKS5 代理，默认在连接系统 VPN 时自动跳过手动代理以避免端口冲突（若使用本地去广告类假 VPN，可手动关闭跳过开关）。

</details>

<details>
<summary><strong>锁屏或切到后台后下载任务被系统杀掉怎么处理？</strong></summary>

- 国产定制 Android 系统通常会在锁屏或后台一段时间后限制网络与后台服务，请在系统【应用管理 → JoyManga → 电池优化 / 省电策略】中设为「无限制」或允许后台高耗电运行，并保持通知权限开启以便显示下载前台服务通知。

</details>

<details>
<summary><strong>导出的 CBZ 在第三方阅读器中打不开或缺少封面？</strong></summary>

- 本应用归档的 `.cbz` 为标准 ZIP 文件（`ComicInfo.xml` 位于根目录，图片以无压缩格式存储），兼容 Tachiyomi、Mihon、Komga、Kavita 等工具。如遇到异常，请确认文件管理器/阅读器具备存储访问权限，或检查文件大小是否因强制中断而不完整。

</details>

---

## 本地开发与构建

维护者请从[项目协作指南](AGENTS.md)进入；模块归属、IPC、数据恢复路径、技术栈取舍与验收方法见[项目架构与开发指南](docs/designs/项目架构与开发指南1229.md)。

### 环境要求

- **Node.js**：`26.13.1`（与 `package.json` 的运行时声明一致）与 **pnpm** `11.16.0`
- **Rust**：稳定版工具链（`rustc` / `cargo`）及 `aarch64-linux-android` target
- **Android 构建依赖**：Java 17、Android SDK 平台 35 与 Build-Tools `35.0.0`、Android NDK `29.0.14206865`（16 KB 页对齐）

### 常用命令

```bash
# 1. 安装前端锁定依赖与启用本地 pre-push 钩子
pnpm install --frozen-lockfile
pnpm setup:hooks

# 2. 启动前端开发服务器（支持在浏览器访问 /tests/ui.html 查看离线模拟界面）
pnpm dev

# 3. 运行全量静态检查与单元测试
#    (prettier + eslint + node --test + vue-tsc && vite build + cargo fmt + cargo clippy + cargo test)
pnpm check

# 4. 生成前后端 TypeScript 绑定（修改 Rust IPC 命令/事件后执行）
pnpm gen:bindings

# 5. 一键本地检查 + 编译打包 + APK 签名与 16 KB 对齐核验（产物输出至 dist-apk/）
pnpm pack:local          # 正式签名 Release APK（需配置 .env.release.local）
pnpm pack:local:test     # 调试签名小体积测试 APK（无需正式签名密码）

# 6. 按需推送 main 代码到 GitHub 或一键执行版本迭代与 GitHub Release 发布
pnpm push:main
pnpm release:local -- patch   # 支持 patch（默认）/ minor / major / X.Y.Z / --dry-run
```

### 本地打包与版本发布流程

仓库采用单一 `main` 主干工作流，APK 编译、签名、校验与发布全部在维护者本机执行；GitHub Actions 仅保留只读代码检查，不产生机器人提交或云端构建产物。

1. **配置本机私密凭据（仅需一次）**：将正式签名证书置于已被 Git 忽略的 `src-tauri/gen/android/app/release.keystore`；将 `.env.release.example` 复制为 `.env.release.local`（同样被 Git 忽略，脚本内置防跟踪门禁），填入 `KEYSTORE_PASSWORD`、`KEY_ALIAS`、`KEY_PASSWORD`、`ANDROID_CERT_SHA256` 与 `Beyondoooars` 账号下的细粒度令牌 `GH_TOKEN`（仅授权 `Beyondoooars/JoyManga` 的 Contents 读写权限）。执行 `pnpm release:check` 可秒级验证证书密码、指纹与 GitHub 发布身份。
2. **版本迭代规范**：版本号遵循 `MAJOR.MINOR.PATCH` 语义化设计（`patch` 用于日常修复与细节优化，`minor` 用于新增功能，`major` 用于重大架构升级；次版本号与修订号均小于 1000），Android `versionCode` 按 `major * 1_000_000 + minor * 1_000 + patch` 严格单调映射。版本升级自动同步 `package.json`、`src-tauri/tauri.conf.json`、`src-tauri/Cargo.toml`、`src-tauri/Cargo.lock`、`tauri.properties` 与本文件徽章。
3. **日常本地打包验收**：每次更新完代码后执行 `pnpm pack:local`（或 `pnpm pack:local:test`），自动串联 `pnpm check`、`aarch64-linux-android` 目标检查、APK 编译、Kotlin 单元测试及签名/包名/ABI/16 KB ZIP 与 ELF 段对齐校验，合格产物输出至 `dist-apk/`。
4. **代码推送与 Release 自动发布**：
   - 仅同步代码到 GitHub：执行 `pnpm push:main`。
   - 发布正式新版本：先可用 `pnpm release:local -- patch --dry-run` 预览版本计划与自动生成的说明；确认无误后执行 `pnpm release:local -- patch`（或 `minor` / `major` / `X.Y.Z`）。脚本先在本地创建 `Beyondoooars` 归属的版本提交并完成签名 APK 构建与全套验包（若失败自动回滚本地未推送的版本提交），通过后原子推送 `main` 与 `vX.Y.Z` 标签，自动提取两版之间的提交生成**分类更新简介与 Commit 记录清单**，将 `joymanga-arm64-v8a.apk` 上传至 Release 草稿并核验远端 SHA-256 摘要后公开为 Latest Release。上传若因网络中断，可执行 `pnpm release:local -- retry` 幂等续传完成同一版本。

---

## 许可与声明

1. **开源协议**：本项目基于 [MIT License](LICENSE) 开源。内嵌第三方组件（OpenCC 简繁词典等）的授权声明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。
2. **免责声明**：本工具仅用于个人离线阅读体验改进与技术研究备份，请勿用于任何商业用途、二次打包分发或侵犯版权的行为；因使用本项目产生的法律责任由使用者自行承担。
