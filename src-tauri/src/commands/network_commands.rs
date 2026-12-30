//! 网络状态上报命令与 Android 原生运行时 JNI 桥接。

#[cfg(target_os = "android")]
use tauri::Manager;

use crate::errors::CommandResult;
use crate::extensions::AppHandleExt;

/// 将平台网络标识归一化为 64 位 FNV-1a 哈希键，使原生 JNI 直通与前端 IPC 上报共享完全一致的比较基准，
/// 避免双通道各自传入原始字符串与哈希导致虚假的换网重连，同时不在内存中驻留系统原始网络名。
pub(crate) fn hash_network_key(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in trimmed.as_bytes() {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    Some(format!("nk:{hash:016x}"))
}

pub(crate) fn apply_metered_state(app: &tauri::AppHandle, metered: bool) {
    let download_manager = app.get_download_manager();
    let mut paused = 0;
    crate::network_state::set_metered_and(metered, || {
        if app.get_config().read().download_only_wifi {
            paused = download_manager.pause_active_tasks_for_metered_network();
        }
    });
    tracing::debug!(metered, "网络计费状态已更新");
    if paused > 0 {
        tracing::info!(
            paused,
            "已切换至计费网络且开启仅 Wi-Fi 下载，自动暂停在途下载任务"
        );
    }
}

pub(crate) fn apply_vpn_snapshot(
    app: &tauri::AppHandle,
    active: bool,
    normalized_key: Option<&str>,
) {
    if crate::network_state::set_network_snapshot(active, normalized_key) {
        tracing::info!(active, "网络路径已变化，重建 HTTP 客户端并取消在途登录");
        app.get_jm_client().cancel_login_for_network_change();
        app.get_jm_client().reload_client_for_network_change(true);
    }
}

/// Android 侧把当前网络是否计费推给后端（当原生 JNI 快通道已激活时仅作幂等兜底，避免慢通道覆写）。
#[tauri::command(async)]
#[specta::specta]
pub async fn set_network_metered(app: tauri::AppHandle, metered: bool) -> CommandResult<()> {
    if cfg!(target_os = "android") && crate::network_state::has_native_sync() {
        return Ok(());
    }
    let _ = tauri::async_runtime::spawn_blocking(move || {
        if cfg!(target_os = "android") && crate::network_state::has_native_sync() {
            return;
        }
        apply_metered_state(&app, metered);
    })
    .await;
    Ok(())
}

/// Android 侧把当前默认网络是否由 VPN 承载以及默认网络标识推给后端。
#[tauri::command(async)]
#[specta::specta]
pub async fn set_network_vpn(
    app: tauri::AppHandle,
    active: bool,
    network_key: Option<String>,
) -> CommandResult<()> {
    if cfg!(target_os = "android") && crate::network_state::has_native_sync() {
        return Ok(());
    }
    let _ = tauri::async_runtime::spawn_blocking(move || {
        if cfg!(target_os = "android") && crate::network_state::has_native_sync() {
            return;
        }
        let normalized = network_key.as_deref().and_then(hash_network_key);
        apply_vpn_snapshot(&app, active, normalized.as_deref());
    })
    .await;
    Ok(())
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_joymanga_app_NativeRuntimeBridge_nativeSyncNetworkState(
    _env: *mut core::ffi::c_void,
    _class: *mut core::ffi::c_void,
    seq: i64,
    metered: u8,
    vpn_active: u8,
    has_key: u8,
    network_key_hash: i64,
) {
    let Some(app) = crate::global_app_handle() else {
        return;
    };
    let seq = u64::try_from(seq).unwrap_or(0);
    let is_metered = metered != 0;
    let is_vpn = vpn_active != 0;
    let normalized_key = (has_key != 0).then(|| format!("nk:{:016x}", network_key_hash as u64));
    tauri::async_runtime::spawn_blocking(move || {
        let download_manager = app.get_download_manager();
        let mut paused = 0;
        let Some(path_changed) = crate::network_state::apply_native_network_snapshot(
            seq,
            is_metered,
            is_vpn,
            normalized_key.as_deref(),
            || {
                if app.get_config().read().download_only_wifi {
                    paused = download_manager.pause_active_tasks_for_metered_network();
                }
            },
        ) else {
            tracing::debug!(seq, "忽略过期原生网络快照");
            return;
        };
        if paused > 0 {
            tracing::info!(
                paused,
                "已切换至计费网络且开启仅 Wi-Fi 下载，自动暂停在途下载任务"
            );
        }
        if path_changed {
            tracing::info!(
                active = is_vpn,
                "原生网络路径已变化，重建 HTTP 客户端并取消在途登录"
            );
            app.get_jm_client().cancel_login_for_network_change();
            app.get_jm_client().reload_client_for_network_change(true);
        }
    });
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_joymanga_app_NativeRuntimeBridge_nativeActiveDownloadCount(
    _env: *mut core::ffi::c_void,
    _class: *mut core::ffi::c_void,
) -> i32 {
    let Some(app) = crate::global_app_handle() else {
        return -1;
    };
    let Some(manager) = app.try_state::<crate::download_manager::DownloadManager>() else {
        return -1;
    };
    i32::try_from(manager.active_running_or_pending_count()).unwrap_or(i32::MAX)
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_joymanga_app_NativeRuntimeBridge_nativeDownloadBatchCompleted(
    _env: *mut core::ffi::c_void,
    _class: *mut core::ffi::c_void,
) -> u8 {
    let Some(app) = crate::global_app_handle() else {
        return 0;
    };
    let Some(manager) = app.try_state::<crate::download_manager::DownloadManager>() else {
        return 0;
    };
    u8::from(manager.queue.batch_completed())
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_joymanga_app_NativeRuntimeBridge_nativeCancelCurrentDownload(
    _env: *mut core::ffi::c_void,
    _class: *mut core::ffi::c_void,
) -> u8 {
    let Some(app) = crate::global_app_handle() else {
        return 0;
    };
    let Some(manager) = app.try_state::<crate::download_manager::DownloadManager>() else {
        return 0;
    };
    u8::from(manager.cancel_first_active_task())
}

#[cfg(test)]
mod tests {
    use super::hash_network_key;

    #[test]
    fn hash_network_key_matches_android_fnv1a64_vector() {
        assert_eq!(hash_network_key("   "), None);
        let hashed = hash_network_key("  wifi-1  ").unwrap();
        assert_eq!(hashed, "nk:5fa5362be7a8b70a");
    }
}
