use std::sync::OnceLock;

use anyhow::Context;
use events::{
    BackgroundFailureEvent, DownloadAllFavoritesEvent, DownloadSpeedEvent, DownloadTaskEvent,
};
use parking_lot::RwLock;
use tauri::{Manager, WebviewWindowBuilder, Wry};

use crate::commands::*;
use crate::config::{Config, ConfigStorage};
use crate::download_manager::DownloadManager;
use crate::jm_client::JmClient;

static GLOBAL_APP_HANDLE: OnceLock<tauri::AppHandle> = OnceLock::new();

pub(crate) fn register_global_app_handle(app: &tauri::AppHandle) {
    let _ = GLOBAL_APP_HANDLE.set(app.clone());
}

pub(crate) fn global_app_handle() -> Option<&'static tauri::AppHandle> {
    GLOBAL_APP_HANDLE.get()
}

mod archive_finalize;
mod archive_intents;
mod archive_merge;
mod atomic_fs;
mod comic_scanner;
mod commands;
mod config;
mod config_updates;
mod cover_cache;
mod crash;
mod credential_cipher;
mod diagnostics;
mod disk_cache;
mod domain_health;
mod download_manager;
mod download_queue;
mod download_scheduler;
mod errors;
mod events;
mod extensions;
mod file_fingerprint;
mod image_data;
mod jm_client;
mod library_catalog;
mod library_sources;
mod logger;
mod network_check;
mod network_state;
mod page_size;
mod reading_state;
mod responses;
mod search_variants;
mod state_recovery;
mod state_transactions;
mod tls;
mod types;
mod utils;
mod zip_limits;

fn generate_context() -> tauri::Context<Wry> {
    tauri::generate_context!()
}

fn ipc_builder() -> tauri_specta::Builder<Wry> {
    tauri_specta::Builder::<Wry>::new()
        .dangerously_cast_bigints_to_number()
        .disable_serde_phases()
        .commands(tauri_specta::collect_commands![
            get_config,
            get_api_domain_presets,
            get_image_domain_presets,
            check_network,
            test_image_download_speed,
            cancel_image_speed_test,
            get_api_domain_status,
            refresh_api_domains_now,
            initialize_android_storage,
            get_session,
            cancel_login,
            logout,
            set_favorite_comic,
            clear_logs,
            clear_cache,
            get_cache_size,
            fetch_latest_release,
            reset_app_state,
            backup_app_data,
            restore_app_data,
            save_config,
            login,
            search_dual,
            get_comic,
            get_favorite_folder,
            get_weekly_info,
            get_weekly,
            get_user_profile,
            get_daily_check_in,
            daily_check_in,
            create_download_task,
            create_download_tasks,
            retry_download_task,
            get_download_tasks,
            get_archive_snapshot,
            get_startup_notices,
            promote_comic_archive,
            pause_download_task,
            resume_download_task,
            cancel_download_task,
            download_comic,
            download_all_favorites,
            get_downloaded_comics,
            diagnose_library,
            get_logs_dir_size,
            export_logs,
            list_directory_entries,
            validate_download_dir,
            get_chapter_reader_data,
            get_reader_image_error,
            close_reader_archive,
            set_network_metered,
            set_network_vpn,
            import_local_comics,
            remove_library_comic,
            get_library_tags,
            create_library_tag,
            update_library_tag,
            delete_library_tag,
            set_comic_tags,
            get_reading_state,
            save_reading_state,
            import_legacy_reading_state,
        ])
        .events(tauri_specta::collect_events![
            DownloadSpeedEvent,
            DownloadTaskEvent,
            DownloadAllFavoritesEvent,
            BackgroundFailureEvent,
            crate::events::ConfigChangedEvent,
            crate::events::LibraryImportsCommittedEvent,
            crate::events::SessionChangedEvent,
            crate::events::FavoriteChangedEvent,
            crate::events::ComicArchiveEvent,
        ])
}

/// TypeScript 绑定的导出配置；契约测试也用它，保证两边生成的是同一份文件。
#[cfg(any(test, feature = "bindings"))]
fn typescript_exporter() -> specta_typescript::Typescript {
    specta_typescript::Typescript::default().header("// @ts-nocheck")
}

#[cfg(feature = "bindings")]
pub fn export_bindings(path: &std::path::Path) -> anyhow::Result<()> {
    ipc_builder()
        .export(typescript_exporter(), path)
        .map_err(|err| anyhow::anyhow!("{err}"))?;
    Ok(())
}

/// 应用自身的页面地址：开发时是 dev 服务器，打包后是 tauri 协议
/// （Android 上 wry 会把它改写成 https://tauri.localhost）。只有这些地址才允许在窗口内导航。
fn is_internal_webview_url(url: &tauri::Url) -> bool {
    match url.scheme() {
        "tauri" | "about" => true,
        // 打包后是 tauri.localhost，开发服务器是 localhost:5005；自定义图片协议 jmimg
        // 在 Android 上也会被改写成 jmimg.localhost。不放行 data:/blob: 或其他无关本机端口，
        // 收窄主 WebView 中 window.JmAndroid 桥接对象的顶层导航暴露面。
        "http" | "https" => match url.host_str() {
            Some("tauri.localhost" | "jmimg.localhost" | "ipc.localhost") => true,
            // 仅在开发调试构建放行 Vite dev server（localhost:5005），Release 包完全禁止导航到本机端口。
            Some("localhost") if cfg!(debug_assertions) => url.port() == Some(5005),
            _ => false,
        },
        _ => false,
    }
}

/// 把外部链接交给系统浏览器/默认应用打开；失败只记日志，不打断用户操作。
fn open_in_system_browser(app: &tauri::AppHandle, url: &tauri::Url) {
    use tauri_plugin_opener::OpenerExt;
    if let Err(error) = app.opener().open_url(url.as_str(), None::<&str>) {
        tracing::warn!(url = %url, %error, "无法交给系统打开链接");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 最先安装崩溃兜底与统一的 ring TLS 密码提供者。
    crash::install(&std::env::temp_dir());
    tls::ensure_crypto_provider();

    let builder = ipc_builder();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        // 阅读器直接通过自定义协议取图，避免每页 base64 编码 + IPC 传输。
        // Android 上会被 wry 重写成 http://jmimg.localhost/<path>，CSP 需放行 https/http。
        .register_asynchronous_uri_scheme_protocol(
            commands::reader_commands::IMAGE_SCHEME,
            |context, request, responder| {
                let app = context.app_handle().clone();
                if let Some(comic_id) =
                    commands::reader_commands::parse_online_cover_comic_id(&request)
                {
                    tauri::async_runtime::spawn(async move {
                        responder.respond(
                            commands::reader_commands::serve_online_cover(&app, comic_id).await,
                        );
                    });
                } else if let Some(avatar_path) =
                    commands::reader_commands::parse_online_avatar_path(&request)
                {
                    tauri::async_runtime::spawn(async move {
                        responder.respond(
                            commands::reader_commands::serve_online_avatar(&app, avatar_path).await,
                        );
                    });
                } else {
                    tauri::async_runtime::spawn_blocking(move || {
                        responder.respond(commands::reader_commands::serve_image(&app, request));
                    });
                }
            },
        )
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
            builder.mount_events(app);

            let config_storage = ConfigStorage::new(app.handle())?;
            register_global_app_handle(app.handle());
            credential_cipher::init_install_salt(config_storage.base_dir());
            // 崩溃报告与滚动日志同目录（书库下的 logs），启动时书库路径还没从配置读出来，
            // 先放在配置目录，等 logger::init 时再改到书库；见下方 set_dir 调用。
            crash::set_dir(config_storage.logs_dir());
            // 封面缩略图缓存放在配置目录下，随应用数据一起管理
            cover_cache::set_dir(Some(config_storage.base_dir().join(".covers")));
            // 页面尺寸缓存同目录策略：导入/旧版书库的解析结果按归档指纹缓存，
            // 避免每次打开章节都重读一遍文件头
            page_size::sizes_cache::set_dir(Some(config_storage.base_dir().join(".page-sizes")));
            commands::reader_commands::thumb_cache::set_dir(Some(
                config_storage.base_dir().join(".thumbs"),
            ));
            commands::reader_commands::online_cover_cache::set_dir(Some(
                config_storage.base_dir().join(".online-covers"),
            ));
            crate::state_transactions::recover(config_storage.config_path());
            // 提交替换 CBZ 前释放阅读器读句柄（持有替换锁后执行，见 atomic_fs）
            crate::commands::reader_commands::install_commit_hook();
            let intent_store_path =
                crate::archive_intents::intents_path(config_storage.config_path());
            let mut initial_config = Config::new(&config_storage)?;
            if let Some(migrated_vault) = credential_cipher::migrate_v040_vault_if_present(
                config_storage.base_dir(),
                &mut initial_config,
            ) {
                if migrated_vault.needs_config_save() {
                    match initial_config.save_to_path(config_storage.config_path()) {
                        Ok(()) => migrated_vault.remove_legacy_file(),
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                "迁回 v0.4.0 凭据后写入配置失败，已保留旧凭据文件待下次重试"
                            );
                        }
                    }
                } else {
                    migrated_vault.remove_legacy_file();
                }
            }
            let config = RwLock::new(initial_config);
            let download_dir = config.read().download_dir.clone();
            let journal_dir = config_storage
                .config_path()
                .parent()
                .map(std::path::Path::to_path_buf);
            // 在后台下载和 WebView 首扫之前处理有归属证明的中断导入。
            let catalog_path = config_storage.config_path().with_file_name(".library.json");
            if let Err(error) = crate::commands::library_features::recover_interrupted_imports(
                &download_dir,
                &catalog_path,
            ) {
                tracing::warn!(%error, "检查未完成的导入失败");
            }
            let _ = std::fs::create_dir_all(&download_dir);
            tauri::async_runtime::spawn_blocking(move || {
                let _guard = crate::library_catalog::CATALOG_LOCK.lock();
                if let Err(err) = atomic_fs::cleanup_residual_trash_with_journal_dir(
                    &download_dir,
                    journal_dir.as_deref(),
                ) {
                    tracing::warn!(error = %err, "清理残留隔离目录失败");
                }
            });
            app.manage(config_storage);
            app.manage(config);
            app.manage(crate::library_catalog::DownloadedLibraryCache::new());
            let startup_notices = crate::download_queue::StartupNotices::default();
            let (intent_store, notices) = crate::archive_intents::ArchiveIntentStore::load_for_app(
                intent_store_path,
                Some(app.handle().clone()),
            )?;
            startup_notices.extend(notices);
            app.manage(intent_store);
            app.manage(startup_notices);
            app.manage(crate::archive_finalize::ArchiveFinalizeState::default());

            let jm_client = JmClient::new(app.handle().clone());
            app.manage(jm_client);

            // 启动后后台刷新最新 API 域名与 APP 接口版本号（失败静默，不阻塞启动）；
            // Android 下先等待首份原生 VPN 状态上报（1.5s 超时兜底），避免开启系统 VPN 时首轮刷新误撞未启动的手动代理。
            let jm_client_for_refresh = app.state::<JmClient>().inner().clone();
            tauri::async_runtime::spawn(async move {
                crate::network_state::wait_for_initial_vpn_snapshot(
                    std::time::Duration::from_millis(1500),
                )
                .await;
                jm_client_for_refresh.refresh_api_domains().await;
                jm_client_for_refresh.refresh_app_version().await;
            });

            logger::init(app.handle())?;
            let download_manager = DownloadManager::new(app.handle().clone())?;
            app.manage(download_manager);
            app.state::<DownloadManager>().restore_pending()?;

            let window_config = app.config().app.windows.first().context("缺少主窗口配置")?;
            let app_handle = app.handle().clone();
            WebviewWindowBuilder::from_config(app.handle(), window_config)
                .context("读取主窗口配置失败")?
                // 兜底：应用里出现的其他站内跳转一律交给系统浏览器，避免整页被网页替换后回不来。
                // 导航回调运行在 WebView 主线程上，而 Android 的插件调用要等主线程处理
                // MainPipe，同步调用会自锁，所以放到后台线程再打开。
                .on_navigation(move |url| {
                    if is_internal_webview_url(url) {
                        return true;
                    }
                    let app_handle = app_handle.clone();
                    let external = url.clone();
                    std::thread::spawn(move || open_in_system_browser(&app_handle, &external));
                    false
                })
                .build()
                .context("创建主窗口失败")?;

            Ok(())
        })
        .run(generate_context())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    /// 去掉注释和纯排版差异，用于比较生成器输出与 prettier 格式化后的 bindings.ts。
    /// prettier 会重排换行、引号、分号、括号，并把多行联合类型写成前导 `|`。
    fn canonical_typescript(source: &str) -> String {
        let mut without_block_comments = String::with_capacity(source.len());
        let mut rest = source;
        loop {
            let Some(start) = rest.find("/*") else {
                without_block_comments.push_str(rest);
                break;
            };
            without_block_comments.push_str(&rest[..start]);
            let Some(end) = rest[start + 2..].find("*/") else {
                break;
            };
            rest = &rest[start + 2 + end + 2..];
        }

        let compact = without_block_comments
            .lines()
            .filter(|line| !line.trim_start().starts_with("//"))
            .flat_map(|line| line.chars().chain(['\n']))
            .filter(|c| !c.is_whitespace())
            .collect::<String>();

        let mut without_leading_unions = String::with_capacity(compact.len());
        let mut previous = '\0';
        for c in compact.chars() {
            if c == '|' && matches!(previous, '=' | ':' | ',' | '<' | '[' | '{') {
                continue;
            }
            without_leading_unions.push(c);
            previous = c;
        }

        without_leading_unions
            .chars()
            .filter(|c| !matches!(c, ';' | ',' | '\'' | '"' | '`' | '(' | ')'))
            .collect()
    }

    /// 用与 `export_bindings` 相同的导出器渲染指定类型（不经过 `ipc_builder()`：
    /// 它在 libtest 里会拉起 Wry 的 DLL 依赖，测试进程启动就失败）。
    fn export_typescript_types(mut types: specta::Types) -> String {
        use tauri_specta::LanguageExt;

        let mut config = tauri_specta::BuilderConfiguration::default();
        config.dangerously_cast_bigints_to_number = true;
        config.disable_serde_phases = true;
        types.register_mut::<super::download_queue::DownloadTaskSnapshot>();
        types.register_mut::<super::events::DownloadTaskEvent>();
        types.register_mut::<super::commands::RestoreOutcome>();
        types.register_mut::<super::reading_state::ReadingStateSnapshot>();
        config.types = types;

        let dir = std::env::temp_dir().join(format!("joymanga-bindings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        let path = dir.join("bindings.ts");
        LanguageExt::export(super::typescript_exporter(), &config, &path)
            .expect("导出 TypeScript 类型");
        let source = std::fs::read_to_string(&path).expect("读取导出的类型");
        let _ = std::fs::remove_dir_all(&dir);
        source
    }

    #[test]
    fn ipc_contract_exports_recoverable_tasks_and_failure_details() {
        // 与 `pnpm gen:bindings` 走同一条导出管线，把代表性类型的声明与 bindings.ts
        // 逐字比对：字段、可空性和枚举分支的变化都不能只改 Rust。
        let generated = export_typescript_types(specta::Types::default());
        let bindings = canonical_typescript(include_str!("../../src/bindings.ts"));

        let mut declarations = 0;
        // 导出文件里的每段 `export type/interface/enum` 都应在 bindings.ts 中出现；
        // 末尾的运行时代码（commands/events 包装）不参与比对。
        for chunk in generated.split("\nexport ").skip(1) {
            if !(chunk.starts_with("type ")
                || chunk.starts_with("interface ")
                || chunk.starts_with("enum "))
            {
                continue;
            }
            let chunk = format!("export {chunk}");
            let declaration = canonical_typescript(&chunk);
            assert!(
                declaration.contains('='),
                "类型声明未能正确规范化：\n{chunk}"
            );
            assert!(
                bindings.contains(&declaration),
                "bindings.ts 缺少或过期的类型声明，请运行 pnpm gen:bindings：\n{chunk}"
            );
            declarations += 1;
        }
        assert!(declarations >= 3, "只检查到 {declarations} 个类型声明");
        for name in [
            "DownloadTaskSnapshot",
            "DownloadTaskEvent",
            "RestoreOutcome",
        ] {
            assert!(
                generated.contains(&format!("export type {name}")),
                "导出的 bindings 缺少 {name}"
            );
        }
    }

    #[test]
    fn bindings_cover_registered_commands_and_events() {
        // 契约测试覆盖类型声明；这里再确认每个注册的命令/事件都在 bindings.ts 里有
        // 对应入口，避免新增命令后只更新了类型、忘了导出调用封装。
        let source = include_str!("lib.rs");
        let bindings = include_str!("../../src/bindings.ts");

        let commands = source
            .split("collect_commands![")
            .nth(1)
            .and_then(|tail| tail.split("])").next())
            .expect("lib.rs 缺少 collect_commands 注册块");
        let mut command_count = 0;
        for line in commands.lines() {
            let name = line.trim().trim_end_matches(',');
            if name.is_empty() || name.starts_with("//") {
                continue;
            }
            assert!(
                bindings.contains(&format!("(\"{name}\""))
                    || bindings.contains(&format!("('{name}'")),
                "bindings.ts 缺少命令：{name}"
            );
            command_count += 1;
        }
        assert!(command_count >= 45, "只检查到 {command_count} 个命令");

        let events = source
            .split("collect_events![")
            .nth(1)
            .and_then(|tail| tail.split("])").next())
            .expect("lib.rs 缺少 collect_events 注册块");
        let event_count = events
            .lines()
            .filter(|line| {
                let name = line.trim().trim_end_matches(',');
                !name.is_empty() && !name.starts_with("//")
            })
            .count();
        assert_eq!(
            bindings.matches(": makeEvent<").count(),
            event_count,
            "bindings.ts 的事件数量与 collect_events 不一致"
        );
    }

    #[test]
    fn webview_navigation_only_stays_inside_the_app() {
        // 设置页的 GitHub / LICENSE 链接交给系统浏览器；应用自身页面（开发服务器、
        // tauri 协议、Android 上的 *.localhost 改写）必须继续在窗口内导航。
        for internal in [
            "tauri://localhost",
            "https://tauri.localhost/index.html",
            "http://localhost:5005/",
            "http://jmimg.localhost/a.jpg",
            "about:blank",
        ] {
            assert!(
                super::is_internal_webview_url(&internal.parse().unwrap()),
                "{internal} 应视为应用内部地址"
            );
        }
        for external in [
            "https://github.com/Beyondoooars/JoyManga",
            "https://github.com/Beyondoooars/JoyManga/blob/main/LICENSE",
            "http://example.com/",
            "mailto:someone@example.com",
        ] {
            assert!(
                !super::is_internal_webview_url(&external.parse().unwrap()),
                "{external} 应交给系统浏览器打开"
            );
        }
    }
}
