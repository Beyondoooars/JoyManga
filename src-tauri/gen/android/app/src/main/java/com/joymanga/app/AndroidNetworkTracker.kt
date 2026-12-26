package com.joymanga.app

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.os.Handler
import android.os.Looper
import android.webkit.WebView
import org.json.JSONObject
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

internal data class TrackedPhysicalNetwork(
    val kind: String,
    val validated: Boolean,
    val notMetered: Boolean,
)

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
                {
                    when (it.kind) {
                        "wifi", "ethernet" -> 0
                        "cell" -> 1
                        else -> 2
                    }
                },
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
    /// 当前可用的物理网络（Wi-Fi/蜂窝）：VPN 开启时默认网络是隧道，
    /// 只有跟踪这一层才能发现底层换网。
    private val physicalNetworks = ConcurrentHashMap<Network, TrackedPhysicalNetwork>()
    private val mainHandler = Handler(Looper.getMainLooper())
    private val registerEpoch = AtomicLong(0)
    private val meteredSeq = AtomicLong(0)
    private val vpnSeq = AtomicLong(0)
    @Volatile private var registered = false
    private var defaultNetworkCallback: ConnectivityManager.NetworkCallback? = null
    private var physicalNetworkCallback: ConnectivityManager.NetworkCallback? = null
    @Volatile private var lastKnownMetered: Boolean? = null
    private var lastAppliedEpoch = -1L
    private var lastPushedMetered: Boolean? = null
    private var lastPushedVpnActive: Boolean? = null
    private var lastPushedNetworkKey: String? = null

    /**
     * 网络切换（Wi-Fi <-> 移动数据）时把"是否计费"推给前端，供「仅 Wi-Fi 下载」判断。
     *
     * 必须监听**默认网络**：按 INTERNET 能力注册回调时，Wi-Fi 与移动数据会各自
     * 触发一次，最后到达的那个说了算——Wi-Fi + 蜂窝并存（或开 VPN）时会把
     * 不计费的 Wi-Fi 误判成计费网络，导致「仅 Wi-Fi 下载」无故暂停。
     */
    fun register() {
        unregister()
        registerEpoch.incrementAndGet()
        registered = true
        try {
            val manager = context.getSystemService(ConnectivityManager::class.java) ?: run {
                registered = false
                return
            }
            seedPhysicalNetworks(manager)

            // 默认网络回调在 VPN 下只报告隧道；额外跟踪物理网络，
            // 把隧道底层的 Wi-Fi↔蜂窝切换也纳入网络路径标识。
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
                    val mSeq = meteredSeq.incrementAndGet()
                    val vSeq = vpnSeq.incrementAndGet()
                    val isVpn = capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
                    val metered = if (isVpn) {
                        effectiveMetered(manager, network, capabilities)
                    } else {
                        !capabilities.hasCapability(NetworkCapabilities.NET_CAPABILITY_NOT_METERED)
                    }
                    pushMetered(metered, mSeq)
                    pushVpn(
                        isVpn,
                        networkPathKey(network, capabilities),
                        vSeq,
                    )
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
            android.util.Log.w("JoyManga", "读取网络计费状态失败", error)
        }
    }

    fun unregister() {
        registered = false
        registerEpoch.incrementAndGet()
        meteredSeq.incrementAndGet()
        vpnSeq.incrementAndGet()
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

    /** 启动/换网/物理网络变化时统一推送一次当前状态。 */
    fun pushCurrentNetworkState() {
        if (!registered) return
        val epoch = registerEpoch.get()
        val mSeq = meteredSeq.incrementAndGet()
        val vSeq = vpnSeq.incrementAndGet()
        mainHandler.post {
            if (!registered || epoch != registerEpoch.get()) return@post
            val manager = context.getSystemService(ConnectivityManager::class.java) ?: return@post
            val network = manager.activeNetwork
            val metered = effectiveMetered(manager, network)
            val vpn = isVpnActive(manager, network)
            val key = networkPathKey(network)
            NativeRuntimeBridge.syncNetworkState(metered, vpn, key)
            if (mSeq == meteredSeq.get()) {
                applyMetered(epoch, metered)
            }
            if (vSeq == vpnSeq.get()) {
                applyVpn(epoch, vpn, key)
            }
        }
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
     * 一次性返回 VPN 标志与网络路径标识，避免两次 JsBridge 调用之间网络切换
     * 拼出从未存在过的组合。返回 JSON 字符串；旧前端仍可用上面两个方法。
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
                { physicalRank(it.value.kind) },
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
     * 按 TRANSPORT_VPN 全局查询会把没开 VPN 的用户也判成"已开启"，从而错误地
     * 跳过用户手动配置的代理。默认网络的能力里出现 TRANSPORT_VPN 才说明流量
     * 真的走 VPN。NET_CAPABILITY_NOT_VPN 在 API 28+ 才存在，这里用传输类型判断。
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

    private fun physicalRank(kind: String): Int = when (kind) {
        "wifi", "ethernet" -> 0
        "cell" -> 1
        else -> 2
    }

    private fun resetLastPushedIfNeeded(epoch: Long) {
        if (lastAppliedEpoch != epoch) {
            lastAppliedEpoch = epoch
            lastPushedMetered = null
            lastPushedVpnActive = null
            lastPushedNetworkKey = null
        }
    }

    private fun pushMetered(metered: Boolean, seq: Long) {
        if (!registered) return
        val epoch = registerEpoch.get()
        mainHandler.post {
            if (!registered || epoch != registerEpoch.get() || seq != meteredSeq.get()) return@post
            val manager = context.getSystemService(ConnectivityManager::class.java)
            val network = manager?.activeNetwork
            NativeRuntimeBridge.syncNetworkState(
                metered,
                if (manager != null) isVpnActive(manager, network) else false,
                networkPathKey(network),
            )
            applyMetered(epoch, metered)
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
            android.util.Log.w("JoyManga", "推送计费状态失败", error)
        }
    }

    private fun pushVpn(active: Boolean, networkKey: String?, seq: Long) {
        if (!registered) return
        val epoch = registerEpoch.get()
        mainHandler.post {
            if (!registered || epoch != registerEpoch.get() || seq != vpnSeq.get()) return@post
            val manager = context.getSystemService(ConnectivityManager::class.java)
            NativeRuntimeBridge.syncNetworkState(
                if (manager != null) effectiveMetered(manager) else false,
                active,
                networkKey,
            )
            applyVpn(epoch, active, networkKey)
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
            android.util.Log.w("JoyManga", "推送 VPN 状态失败", error)
        }
    }
}
