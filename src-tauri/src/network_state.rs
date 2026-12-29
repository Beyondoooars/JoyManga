//! 运行期网络状态：是否计费（用于"仅 Wi-Fi 下载"）与是否处于 VPN。
//!
//! Android 上由 Kotlin 侧通过 `ConnectivityManager` 判断并在变化时推送；
//! 非 Android 环境（开发/测试）一律视为不计费、无 VPN。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use parking_lot::{Mutex, RwLock};

/// 首次平台上报之前，METERED 的初始值不代表实际网络。
static METERED: AtomicBool = AtomicBool::new(false);
/// 是否已经收到过明确网络状态。Android 的仅 Wi-Fi 任务在此之前保持排队。
static KNOWN: AtomicBool = AtomicBool::new(false);
static DOWNLOAD_POLICY_CHANGES: std::sync::LazyLock<tokio::sync::watch::Sender<()>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::channel(()).0);
/// 当前默认网络是否由 VPN 承载。
static VPN: AtomicBool = AtomicBool::new(false);
/// Android 是否已收到首份 VPN/网络路径上报（避免冷启动首轮请求在 VPN 已开启时误走未启动的本地手动代理）。
static VPN_KNOWN: AtomicBool = AtomicBool::new(false);
static VPN_READY_CHANGES: std::sync::LazyLock<tokio::sync::watch::Sender<()>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::channel(()).0);
/// 平台给出的默认网络标识（Wi-Fi/蜂窝的具体网络）。仅用于识别“换了网络”，
/// 不写入日志，也不参与代理选择。
static NETWORK_KEY: RwLock<Option<String>> = RwLock::new(None);
/// 快照写入锁：VPN 标志、网络标识与原生单调序号必须成对更新，避免并发推送乱序或交错。
static NETWORK_SNAPSHOT_LOCK: Mutex<()> = Mutex::new(());
/// 最近一次通过 Android 原生 JNI 接收的全局单调序号；非零表示 JNI 快通道已激活。
static LAST_NATIVE_SEQ: AtomicU64 = AtomicU64::new(0);
/// 计费状态更新、自动暂停和任务创建/恢复共用的临界区。
/// 写锁内完成状态切换与暂停扫描；读锁内完成许可检查与状态变更。
static DOWNLOAD_NETWORK_LOCK: RwLock<()> = RwLock::new(());
/// 网络路径代际。VPN、手动代理或默认网络变化时递增；请求在启动时记录代际，
/// 写回线路健康状态前核对，避免旧路径的结果污染新路径。
static NETWORK_EPOCH: AtomicU64 = AtomicU64::new(0);
/// 代际校验与状态写回必须和“推进代际并清理”互斥，避免检查后的竞态窗口。
static NETWORK_EPOCH_LOCK: RwLock<()> = RwLock::new(());

/// 测试串行锁：这两个开关是进程级全局状态，而 `cargo test` 默认并行执行用例。
/// 本模块与 `config` 里的代理选择用例都必须持有它，否则会读到对方刚设置的值。
#[cfg(test)]
pub(crate) static STATE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub fn set_metered(metered: bool) {
    set_metered_and(metered, || {});
}

pub fn set_metered_and(metered: bool, on_metered: impl FnOnce()) {
    with_download_policy(|| {
        METERED.store(metered, Ordering::Relaxed);
        KNOWN.store(true, Ordering::Release);
        if metered {
            on_metered();
        }
        notify_download_policy_changed();
    });
}

pub fn notify_download_policy_changed() {
    DOWNLOAD_POLICY_CHANGES.send_replace(());
}

/// 任务保持 Pending，因此手动暂停、取消和计费网络自动暂停仍由原状态机处理。
pub async fn wait_for_initial_download_network(only_wifi: impl Fn() -> bool) {
    let mut changes = DOWNLOAD_POLICY_CHANGES.subscribe();
    // 先订阅再检查。即使首次上报发生在检查和 await 之间也会唤醒。
    while with_download_state(|| only_wifi() && !is_known()) {
        changes.changed().await.expect("进程级下载策略通道不会关闭");
    }
}

/// 配置提交、网络状态更新与自动暂停共用写锁，避免两侧分别读取旧值。
pub fn with_download_policy<T>(action: impl FnOnce() -> T) -> T {
    let _guard = DOWNLOAD_NETWORK_LOCK.write();
    action()
}

/// 冷启动恢复也保持读锁，使首份平台状态不会被暂停扫描覆盖。
pub fn with_download_state<T>(action: impl FnOnce() -> T) -> T {
    let _guard = DOWNLOAD_NETWORK_LOCK.read();
    action()
}

/// 创建或恢复任务时，许可检查与状态切换必须和计费网络暂停互斥。
pub fn with_download_permission<T>(
    action: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let _guard = DOWNLOAD_NETWORK_LOCK.read();
    action()
}

pub fn is_metered() -> bool {
    METERED.load(Ordering::Relaxed)
}

pub fn is_known() -> bool {
    KNOWN.load(Ordering::Acquire)
}

/// 更新 VPN 状态，返回是否发生了变化。
///
/// 变化时调用方要重建 HTTP 客户端：`Config::apply_proxy` 会据此决定是否跳过手动代理。
pub fn set_vpn(active: bool) -> bool {
    let changed = VPN.swap(active, Ordering::SeqCst) != active;
    if !VPN_KNOWN.swap(true, Ordering::Release) {
        VPN_READY_CHANGES.send_replace(());
    }
    changed
}

/// Android 冷启动后台发包前等待原生层/WebView 送达首份 VPN 状态（超时兜底不死等）。
pub async fn wait_for_initial_vpn_snapshot(max_wait: std::time::Duration) {
    if !cfg!(target_os = "android") || VPN_KNOWN.load(Ordering::Acquire) {
        return;
    }
    let mut rx = VPN_READY_CHANGES.subscribe();
    if VPN_KNOWN.load(Ordering::Acquire) {
        return;
    }
    let _ = tokio::time::timeout(max_wait, rx.changed()).await;
}

/// Android 原生 JNI 快通道是否已送达过权威快照。
/// 一旦快通道已激活，延迟到达的 WebView IPC 慢通道不再覆写网络状态，杜绝后台恢复时过期回写。
pub fn has_native_sync() -> bool {
    LAST_NATIVE_SEQ.load(Ordering::Acquire) > 0
}

/// 原子应用来自 Android 原生 JNI 的带单调序号快照（计费标志 + VPN + 路径键）。
/// 若序号落后于已应用快照则直接丢弃，返回 `None`；接受时返回 `Some(vpn_or_key_changed)`。
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn apply_native_network_snapshot(
    seq: u64,
    metered: bool,
    vpn_active: bool,
    network_key: Option<&str>,
    on_metered: impl FnOnce(),
) -> Option<bool> {
    let _snapshot_guard = NETWORK_SNAPSHOT_LOCK.lock();
    let prev_seq = LAST_NATIVE_SEQ.load(Ordering::Acquire);
    if seq > 0 && seq < prev_seq {
        return None;
    }
    if seq > prev_seq {
        LAST_NATIVE_SEQ.store(seq, Ordering::Release);
    }
    set_metered_and(metered, on_metered);
    let vpn_changed = set_vpn(vpn_active);
    let key_changed = update_network_key_locked(network_key);
    Some(vpn_changed || key_changed)
}

fn update_network_key_locked(network_key: Option<&str>) -> bool {
    match network_key {
        Some(key) => {
            let next = key.trim();
            let next = (!next.is_empty()).then(|| next.to_string());
            let mut current = NETWORK_KEY.write();
            let known = current.is_some();
            if *current == next {
                false
            } else if !known {
                // 首个快照只记录基线；旧版原生没有 key，不能把“第一次拿到标识”当成换网。
                *current = next;
                false
            } else {
                *current = next;
                true
            }
        }
        None => false,
    }
}

/// 同时更新 VPN 标志与默认网络标识，返回网络路径是否发生变化。
///
/// 只翻转 VPN 布尔值不够：Wi-Fi 与蜂窝网络互切时 VPN 可能都是 false，
/// 但连接池和线路健康状态同样不能跨网络复用。`network_key` 为 `None`
/// 表示平台未提供标识（旧版原生层），此时只比较 VPN 状态。
/// 首次拿到标识只建立基线，不视为换网：冷启动不应因此重建客户端。
pub fn set_network_snapshot(active: bool, network_key: Option<&str>) -> bool {
    let _snapshot_guard = NETWORK_SNAPSHOT_LOCK.lock();
    let vpn_changed = set_vpn(active);
    let key_changed = update_network_key_locked(network_key);
    vpn_changed || key_changed
}

pub fn is_vpn_active() -> bool {
    VPN.load(Ordering::SeqCst)
}

/// 网络路径代际快照。请求开始时记录，写回健康状态前用
/// [`epoch_is_current`] 核对。
pub fn network_epoch() -> u64 {
    NETWORK_EPOCH.load(Ordering::SeqCst)
}

/// 原子推进代际并清理旧路径状态。清理期间旧请求不能完成健康写回。
pub fn change_network_path(clear: impl FnOnce()) {
    let _guard = NETWORK_EPOCH_LOCK.write();
    NETWORK_EPOCH.fetch_add(1, Ordering::SeqCst);
    clear();
}

/// 仅在代际仍有效时执行写回；校验和写入不能被网络切换插入。
pub fn with_current_epoch<T>(epoch: u64, write_back: impl FnOnce() -> T) -> Option<T> {
    let _guard = NETWORK_EPOCH_LOCK.read();
    if epoch_is_current(epoch) {
        Some(write_back())
    } else {
        None
    }
}

/// 结果是否仍属于当前网络路径。返回 false 时不得写回线路健康状态或
/// 最近成功线路。
pub fn epoch_is_current(epoch: u64) -> bool {
    network_epoch() == epoch
}

/// Android 网络未知时保留队列的 Pending 状态，由章节调度在首份网络状态前等待。
pub fn should_pause_restored_download(only_wifi: bool) -> bool {
    only_wifi && is_known() && is_metered()
}

/// 结合用户设置判断此刻是否允许下载。
/// - 未开启"仅 Wi-Fi"：永远允许；
/// - 开启但 Android 尚未上报网络状态：新请求暂缓，已恢复的任务留在队列；
/// - 已知为计费网络：拒绝，并返回可展示的原因。
pub fn download_allowed(only_wifi: bool) -> Result<(), String> {
    if only_wifi && cfg!(target_os = "android") && !is_known() {
        return Err("正在确认网络状态，请稍后重试下载".to_string());
    }
    if !only_wifi || !is_metered() {
        return Ok(());
    }
    Err("当前是移动数据/计费网络，已按设置暂停下载。连接 Wi-Fi 后重试，或在设置中关闭「仅 Wi-Fi 下载」".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn only_wifi_blocks_metered_network() {
        let _guard = STATE_TEST_LOCK.lock();
        set_metered(true);
        assert!(download_allowed(false).is_ok());
        let error = download_allowed(true).unwrap_err();
        assert!(error.contains("仅 Wi-Fi"));
    }

    #[test]
    fn metered_change_waits_for_task_permission_and_resume() {
        let _guard = STATE_TEST_LOCK.lock();
        set_metered(false);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let resumed = std::thread::spawn(move || {
            with_download_permission(|| {
                download_allowed(true).map_err(anyhow::Error::msg)?;
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            })
        });
        entered_rx.recv().unwrap();
        let (paused_tx, paused_rx) = std::sync::mpsc::channel();
        let pause = std::thread::spawn(move || {
            set_metered_and(true, || {
                paused_tx.send(()).unwrap();
            });
        });
        assert!(paused_rx.recv_timeout(Duration::from_millis(30)).is_err());
        release_tx.send(()).unwrap();
        resumed.join().unwrap().unwrap();
        pause.join().unwrap();
        assert!(download_allowed(true).is_err());
        set_metered(false);
    }

    #[test]
    fn wifi_only_waits_for_first_network_or_disabled_policy() {
        let _guard = STATE_TEST_LOCK.lock();
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                for release_via_network in [true, false] {
                    KNOWN.store(false, Ordering::Relaxed);
                    let only_wifi = AtomicBool::new(true);
                    let gate =
                        wait_for_initial_download_network(|| only_wifi.load(Ordering::Relaxed));
                    tokio::pin!(gate);
                    tokio::select! {
                        biased;
                        () = &mut gate => panic!("首次上报前不应启动下载"),
                        () = std::future::ready(()) => {}
                    }
                    if release_via_network {
                        set_metered(false);
                    } else {
                        only_wifi.store(false, Ordering::Relaxed);
                        notify_download_policy_changed();
                    }
                    gate.await;
                }
            });
        set_metered(false);
    }

    #[test]
    fn unknown_network_defers_only_wifi_restore_decision() {
        let _guard = STATE_TEST_LOCK.lock();
        KNOWN.store(false, Ordering::Relaxed);
        METERED.store(false, Ordering::Relaxed);
        assert!(!should_pause_restored_download(true));
        assert!(!should_pause_restored_download(false));
        set_metered(true);
        assert!(should_pause_restored_download(true));
        set_metered(false);
        assert!(!should_pause_restored_download(true));
    }

    #[test]
    fn unmetered_network_always_allowed() {
        let _guard = STATE_TEST_LOCK.lock();
        set_metered(false);
        assert!(download_allowed(true).is_ok());
    }

    #[test]
    fn vpn_flag_reports_only_real_transitions() {
        let _guard = STATE_TEST_LOCK.lock();
        assert!(set_vpn(true));
        assert!(!set_vpn(true));
        assert!(is_vpn_active());
        assert!(set_vpn(false));
        assert!(!is_vpn_active());
    }

    #[test]
    fn network_snapshot_detects_key_and_vpn_changes() {
        let _guard = STATE_TEST_LOCK.lock();
        *NETWORK_KEY.write() = None;
        let _ = set_vpn(false);
        // 首个快照只建立基线，不算网络变化。
        assert!(!set_network_snapshot(false, Some("test-wifi-a")));
        assert!(!set_network_snapshot(false, Some("test-wifi-a")));
        // Wi-Fi ↔ 蜂窝：VPN 标志不变，但默认网络已切换
        assert!(set_network_snapshot(false, Some("test-cell-b")));
        // 未提供标识时只比较 VPN
        assert!(set_network_snapshot(true, None));
        assert!(!set_network_snapshot(true, None));
        assert!(set_network_snapshot(false, None));
        assert!(!set_network_snapshot(false, None));
        *NETWORK_KEY.write() = None;
    }

    #[test]
    fn stale_epoch_is_rejected_after_network_change() {
        let _guard = STATE_TEST_LOCK.lock();
        let snapshot = network_epoch();
        change_network_path(|| {});
        assert!(!epoch_is_current(snapshot));
        assert!(epoch_is_current(network_epoch()));
    }

    #[test]
    fn network_change_waits_for_current_epoch_write_back() {
        let _guard = STATE_TEST_LOCK.lock();
        let epoch = network_epoch();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let write_back = std::thread::spawn(move || {
            with_current_epoch(epoch, || {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            })
        });
        entered_rx.recv().unwrap();
        let (changed_tx, changed_rx) = std::sync::mpsc::channel();
        let change = std::thread::spawn(move || {
            change_network_path(|| {});
            changed_tx.send(()).unwrap();
        });
        assert!(changed_rx.recv_timeout(Duration::from_millis(30)).is_err());
        release_tx.send(()).unwrap();
        assert_eq!(write_back.join().unwrap(), Some(()));
        change.join().unwrap();
        assert!(!epoch_is_current(epoch));
    }
}
