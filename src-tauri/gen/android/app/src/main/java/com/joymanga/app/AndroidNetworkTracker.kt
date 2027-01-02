package com.joymanga.app

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.webkit.WebView
import org.json.JSONObject
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

internal data class TrackedPhysicalNetwork(
    val kind: String,
    val validated: Boolean,
    val notMetered: Boolean,
)

private fun physicalNetworkRank(kind: String): Int = when (kind) {
    "wifi", "ethernet" -> 0
    "cell" -> 1
    else -> 2
}

internal fun computeEffectiveMetered(
    hasActiveNetwork: Boolean,
    isVpn: Boolean,
    defaultNotMetered: Boolean?,
    fallbackManagerMetered: Boolean,
    previousMetered: Boolean?,
    physicals: Collection<TrackedPhysicalNetwork>,
): Boolean {
    if (!hasActiveNetwork) {
        return previousMetered ?: true
    }
    if (isVpn) {
        if (physicals.isEmpty()) {
            return true
        }
        val best = physicals.minWithOrNull(
            compareBy<TrackedPhysicalNetwork>(
                { if (it.validated) 0 else 1 },
                { physicalNetworkRank(it.kind) },
            ),
        ) ?: return true
        if (!best.validated && physicals.any { it.kind == "cell" && !it.notMetered }) {
            return true
        }
        return !best.notMetered
    }
    return if (defaultNotMetered != null) {
        !defaultNotMetered
    } else {
        fallbackManagerMetered
    }
}

internal class AndroidNetworkTracker(
    private val context: Context,
    private val webViewProvider: () -> WebView?,
) {
    companion object {
        // 进程级单调递增序号：MainActivity 与 DownloadService 的网络跟踪器共用，
        // 避免并发 JNI 投递乱序或后台切换时旧快照覆写最新网络状态。
        private val globalSnapshotSeq = AtomicLong(0)
    }

    // 当前可用的物理网络（Wi-Fi/蜂窝）：VPN 开启时默认网络是隧道，
    // 只有跟踪这一层才能发现底层换网。
    private val physicalNetworks = ConcurrentHashMap<Network, TrackedPhysicalNetwork>()
    private val mainHandler = Handler(Looper.getMainLooper())
    private val seqGate = MonotonicSeqGate(globalSnapshotSeq)
    private var defaultNetworkCallback: ConnectivityManager.NetworkCallback? = null
    private var physicalNetworkCallback: ConnectivityManager.NetworkCallback? = null
    @Volatile private var lastKnownMetered: Boolean? = null
    private var lastAppliedEpoch = -1L
    private var lastPushedMetered: Boolean? = null
    private var lastPushedVpnActive: Boolean? = null
    private var lastPushedNetworkKey: String? = null

    /**
     * 网络切换（Wi-Fi <-> 移动数据）时把"是否计费"与 VPN/网络路径标识作为原子快照推送，
     * 避免拆成两次投递拼出从未存在过的撕裂组合。
     */
    fun register() {
        unregister()
        seqGate.activate()
        try {
            val manager = context.getSystemService(ConnectivityManager::class.java) ?: run {
                seqGate.deactivate()
                return
            }
            seedPhysicalNetworks(manager)

            val physicalRequest = NetworkRequest.Builder()
                .addCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET)
                .addCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                .build()
            val physicalCallback = object : ConnectivityManager.NetworkCallback() {
                override fun onAvailable(network: Network) {
                    if (updatePhysicalNetwork(manager, network)) {
                        pushCurrentNetworkState()
                    }
                }

                override fun onCapabilitiesChanged(
                    network: Network,
                    capabilities: NetworkCapabilities,
                ) {
                    physicalNetworks[network] = TrackedPhysicalNetwork(
                        physicalKind(capabilities),
                        capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED),
                        capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED),
                    )
                    pushCurrentNetworkState()
                }

                override fun onLost(network: Network) {
                    physicalNetworks.remove(network)
                    pushCurrentNetworkState()
                }
            }
            manager.registerNetworkCallback(physicalRequest, physicalCallback)
            physicalNetworkCallback = physicalCallback

            val defaultCallback = object : ConnectivityManager.NetworkCallback() {
                override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) {
                    // 无论是否开启 VPN，一律经 effectiveMetered 统一计算并刷新 lastKnownMetered，
                    // 保证非 VPN 切换后短时断网也能保留最新的真实计费状态。
                    val metered = effectiveMetered(manager, network, capabilities)
                    val isVpn = capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
                    val key = networkPathKey(network, capabilities)
                    pushNetworkSnapshot(metered, isVpn, key)
                }

                override fun onLost(network: Network) {
                    pushCurrentNetworkState()
                }
            }
            manager.registerDefaultNetworkCallback(defaultCallback)
            defaultNetworkCallback = defaultCallback

            pushCurrentNetworkState()
        } catch (error: Exception) {
            unregister()
            Log.w("JoyManga", "读取网络计费状态失败", error)
        }
    }

    fun unregister() {
        seqGate.deactivate()
        val manager = try {
            context.getSystemService(ConnectivityManager::class.java)
        } catch (_: Exception) {
            null
        }
        defaultNetworkCallback?.let { callback ->
            try {
                manager?.unregisterNetworkCallback(callback)
            } catch (_: Exception) {}
        }
        physicalNetworkCallback?.let { callback ->
            try {
                manager?.unregisterNetworkCallback(callback)
            } catch (_: Exception) {}
        }
        defaultNetworkCallback = null
        physicalNetworkCallback = null
        physicalNetworks.clear()
    }

    /** Activity 回到前台时强制清空去重缓存并重新同步一次，确保锁屏后台期间任何未送达 WebView 的状态立即对齐。 */
    fun forcePushCurrentNetworkState() {
        lastPushedMetered = null
        lastPushedVpnActive = null
        lastPushedNetworkKey = null
        pushCurrentNetworkState()
    }

    /** 启动/换网/物理网络变化时统一采集并推送一份原子快照。 */
    fun pushCurrentNetworkState() {
        val ticket = seqGate.nextTicket() ?: return
        mainHandler.post {
            if (!seqGate.isCurrent(ticket)) return@post
            val manager = context.getSystemService(ConnectivityManager::class.java) ?: return@post
            val network = manager.activeNetwork
            val metered = effectiveMetered(manager, network)
            val vpn = isVpnActive(manager, network)
            val key = networkPathKey(network)
            dispatchSnapshotOnMainThread(ticket.epoch, ticket.seq, metered, vpn, key)
        }
    }

    private fun pushNetworkSnapshot(metered: Boolean, vpn: Boolean, networkKey: String?) {
        val ticket = seqGate.nextTicket() ?: return
        mainHandler.post {
            if (!seqGate.isCurrent(ticket)) return@post
            dispatchSnapshotOnMainThread(ticket.epoch, ticket.seq, metered, vpn, networkKey)
        }
    }

    private fun dispatchSnapshotOnMainThread(
        epoch: Long,
        seq: Long,
        metered: Boolean,
        vpn: Boolean,
        networkKey: String?,
    ) {
        NativeRuntimeBridge.syncNetworkState(seq, metered, vpn, networkKey)
        applyMetered(epoch, metered)
        applyVpn(epoch, vpn, networkKey)
    }

    fun isMetered(): Boolean {
        val manager = context.getSystemService(ConnectivityManager::class.java) ?: return false
        return effectiveMetered(manager)
    }

    fun isVpnActive(): Boolean {
        val manager = context.getSystemService(ConnectivityManager::class.java) ?: return false
        return isVpnActive(manager)
    }

    fun networkKey(): String {
        val manager = context.getSystemService(ConnectivityManager::class.java)
        return networkPathKey(manager?.activeNetwork)
    }

    /**
     * 一次性返回 VPN 标志、计费标志与网络路径标识，避免多次 JsBridge 调用之间网络切换
     * 拼出从未存在过的组合。
     */
    fun networkSnapshot(): String {
        val manager = context.getSystemService(ConnectivityManager::class.java)
        val network = manager?.activeNetwork
        return JSONObject()
            .put("active", if (manager != null) isVpnActive(manager, network) else false)
            .put("metered", if (manager != null) effectiveMetered(manager, network) else false)
            .put("networkKey", networkPathKey(network))
            .toString()
    }

    /**
     * 避免异步回调就绪前的冷启动竞态：同步抓取已有的物理网络填入缓存。
     */
    @Suppress("DEPRECATION")
    private fun seedPhysicalNetworks(manager: ConnectivityManager) {
        try {
            for (network in manager.allNetworks) {
                val capabilities = manager.getNetworkCapabilities(network) ?: continue
                if (capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_INTERNET) &&
                    capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_VPN)
                ) {
                    physicalNetworks[network] = TrackedPhysicalNetwork(
                        physicalKind(capabilities),
                        capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED),
                        capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED),
                    )
                }
            }
        } catch (_: Exception) {}
    }

    private fun selectBestPhysicalNetwork(): Map.Entry<Network, TrackedPhysicalNetwork>? =
        physicalNetworks.entries.minWithOrNull(
            compareBy<Map.Entry<Network, TrackedPhysicalNetwork>>(
                { if (it.value.validated) 0 else 1 },
                { physicalNetworkRank(it.value.kind) },
                { it.key.toString().toLongOrNull() ?: Long.MAX_VALUE },
                { it.key.toString() },
            ),
        )

    private fun effectiveMetered(
        manager: ConnectivityManager,
        network: Network? = manager.activeNetwork,
        knownCapabilities: NetworkCapabilities? = null,
    ): Boolean {
        val caps = if (network != null) (knownCapabilities ?: manager.getNetworkCapabilities(network)) else null
        val isVpn = caps?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true
        val defaultNotMetered = caps?.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
        val computed = computeEffectiveMetered(
            hasActiveNetwork = network != null,
            isVpn = isVpn,
            defaultNotMetered = defaultNotMetered,
            fallbackManagerMetered = manager.isActiveNetworkMetered,
            previousMetered = lastKnownMetered,
            physicals = physicalNetworks.values,
        )
        if (network != null) {
            lastKnownMetered = computed
        }
        return computed
    }

    /**
     * 当前默认网络是否由 VPN 承载。
     *
     * 只看默认网络：部分 ROM 会常驻一个未激活的 VPN 配置（或分应用代理），
     * 按全局网络查询会把没开 VPN 的用户也判成"已开启"，从而错误跳过手动代理。
     * 默认网络能力里出现 TRANSPORT_VPN 才说明流量真的走 VPN。
     */
    private fun isVpnActive(
        manager: ConnectivityManager,
        network: Network? = manager.activeNetwork,
    ): Boolean {
        val capabilities = manager.getNetworkCapabilities(network) ?: return false
        return capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
    }

    /**
     * 路径标识 = 默认网络 + 当前承载流量的物理网络。
     * VPN 开启时默认网络是隧道，只有后半段能反映底层 Wi-Fi/蜂窝切换。
     */
    private fun networkPathKey(
        network: Network?,
        knownCapabilities: NetworkCapabilities? = null,
    ): String =
        "${network?.toString() ?: "none"}|${physicalPathKey(network, knownCapabilities)}"

    private fun updatePhysicalNetwork(manager: ConnectivityManager, network: Network): Boolean {
        val capabilities = manager.getNetworkCapabilities(network) ?: return false
        physicalNetworks[network] = TrackedPhysicalNetwork(
            physicalKind(capabilities),
            capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_VALIDATED),
            capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED),
        )
        return true
    }

    private fun physicalKind(capabilities: NetworkCapabilities): String = when {
        capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) -> "wifi"
        capabilities.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) -> "ethernet"
        capabilities.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) -> "cell"
        else -> "other"
    }

    /**
     * Wi-Fi/有线优先，其次蜂窝；同类型按 netId 排序，保证标识稳定。
     * 未开启 VPN 时直接采用当前默认网络，避免非默认的备用物理网络引发虚假切换；
     * 开启 VPN 时优先挑选已验证（validated）的底层物理链路。
     */
    private fun physicalPathKey(
        activeNetwork: Network? = null,
        knownCapabilities: NetworkCapabilities? = null,
    ): String {
        if (activeNetwork != null) {
            val caps = knownCapabilities
                ?: context.getSystemService(ConnectivityManager::class.java)?.getNetworkCapabilities(activeNetwork)
            if (caps != null && !caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) {
                return "${physicalKind(caps)}:$activeNetwork"
            }
        }
        val best = selectBestPhysicalNetwork() ?: return "none"
        return "${best.value.kind}:${best.key}"
    }

    private fun resetLastPushedIfNeeded(epoch: Long) {
        if (lastAppliedEpoch != epoch) {
            lastAppliedEpoch = epoch
            lastPushedMetered = null
            lastPushedVpnActive = null
            lastPushedNetworkKey = null
        }
    }

    private fun applyMetered(epoch: Long, metered: Boolean) {
        val webView = webViewProvider() ?: return
        resetLastPushedIfNeeded(epoch)
        if (lastPushedMetered == metered) return
        try {
            webView.evaluateJavascript(
                "window.dispatchEvent(new CustomEvent('jm-network-metered', {detail:$metered}))",
                null,
            )
            lastPushedMetered = metered
        } catch (error: Exception) {
            Log.w("JoyManga", "推送计费状态失败", error)
        }
    }

    private fun applyVpn(epoch: Long, active: Boolean, networkKey: String?) {
        val webView = webViewProvider() ?: return
        resetLastPushedIfNeeded(epoch)
        if (lastPushedVpnActive == active && lastPushedNetworkKey == networkKey) return
        val detail = escapeJsonForJs(
            JSONObject().put("active", active).put("networkKey", networkKey ?: JSONObject.NULL).toString(),
        )
        try {
            webView.evaluateJavascript(
                "window.dispatchEvent(new CustomEvent('jm-network-vpn', {detail:$detail}))",
                null,
            )
            lastPushedVpnActive = active
            lastPushedNetworkKey = networkKey
        } catch (error: Exception) {
            Log.w("JoyManga", "推送 VPN 状态失败", error)
        }
    }
}

/**
 * 将全局单调序号递增与本实例最新序号记录合并为同一临界区，
 * 杜绝后台 ConnectivityThread 与主线程并发分配序号时发生旧序号倒退覆写。
 */
internal class MonotonicSeqGate(private val globalSeq: AtomicLong = AtomicLong(0)) {
    data class Ticket(val epoch: Long, val seq: Long)

    private val lock = Any()
    private var active = false
    private var epoch = 0L
    private var lastLocalSeq = 0L

    fun activate(): Long = synchronized(lock) {
        epoch += 1
        active = true
        epoch
    }

    fun deactivate() = synchronized(lock) {
        active = false
        epoch += 1
        lastLocalSeq = globalSeq.incrementAndGet()
    }

    fun nextTicket(onAllocated: (() -> Unit)? = null): Ticket? = synchronized(lock) {
        if (!active) return null
        val seq = globalSeq.incrementAndGet()
        onAllocated?.invoke()
        lastLocalSeq = seq
        Ticket(epoch, seq)
    }

    fun isCurrent(ticket: Ticket): Boolean = synchronized(lock) {
        active && ticket.epoch == epoch && ticket.seq == lastLocalSeq
    }
}
