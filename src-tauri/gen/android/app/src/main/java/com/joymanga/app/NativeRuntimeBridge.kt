package com.joymanga.app

internal object NativeRuntimeBridge {
    internal fun fnv1a64(text: String): Long {
        var hash = -3750763034362895579L // 0xcbf29ce484222325uL.toLong()
        for (b in text.encodeToByteArray()) {
            hash = hash xor (b.toLong() and 0xffL)
            hash *= 1099511628211L // 0x100000001b3L
        }
        return hash
    }

    fun syncNetworkState(seq: Long, metered: Boolean, vpnActive: Boolean, networkKey: String?) {
        val trimmed = networkKey?.trim().orEmpty()
        val hasKey = trimmed.isNotEmpty()
        val hash = if (hasKey) fnv1a64(trimmed) else 0L
        try {
            nativeSyncNetworkState(seq, metered, vpnActive, hasKey, hash)
        } catch (_: UnsatisfiedLinkError) {
            // JVM 单元测试未加载 libjoymanga_lib.so 时静默忽略
        }
    }

    fun activeDownloadCount(): Int = try {
        nativeActiveDownloadCount()
    } catch (_: UnsatisfiedLinkError) {
        -1
    }

    fun downloadBatchCompleted(): Boolean = try {
        nativeDownloadBatchCompleted()
    } catch (_: UnsatisfiedLinkError) {
        false
    }

    fun cancelCurrentDownload(): Boolean = try {
        nativeCancelCurrentDownload()
    } catch (_: UnsatisfiedLinkError) {
        false
    }

    @JvmStatic
    private external fun nativeSyncNetworkState(
        seq: Long,
        metered: Boolean,
        vpnActive: Boolean,
        hasKey: Boolean,
        networkKeyHash: Long,
    )

    @JvmStatic
    private external fun nativeActiveDownloadCount(): Int

    @JvmStatic
    private external fun nativeDownloadBatchCompleted(): Boolean

    @JvmStatic
    private external fun nativeCancelCurrentDownload(): Boolean
}
