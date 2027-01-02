package com.joymanga.app

import com.joymanga.app.DownloadStatusState.Change
import com.joymanga.app.DownloadStatusState.Presentation
import com.joymanga.app.ActivityLifecycleState.DownloadOwner
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

class AndroidStateTest {
    @get:Rule val files = TemporaryFolder()

    @Test
    fun cancelActiveSafCopyClosesItsProviderAndLeavesTheNextRequestUsable() {
        val reading = java.util.concurrent.CountDownLatch(1)
        val closed = java.util.concurrent.CountDownLatch(1)
        val slowProvider = object : java.io.InputStream() {
            override fun read(): Int {
                reading.countDown()
                check(closed.await(5, java.util.concurrent.TimeUnit.SECONDS))
                return -1
            }
            override fun close() { closed.countDown() }
        }
        val transfer = SafTransfer()
        val output = java.io.ByteArrayOutputStream()
        val worker = java.util.concurrent.FutureTask {
            runCatching { transfer.useProviderStream(slowProvider) { transfer.copy(it, output) } }.exceptionOrNull()
        }
        Thread(worker).start()
        assertTrue(reading.await(5, java.util.concurrent.TimeUnit.SECONDS))
        transfer.cancel()
        assertTrue(worker.get(5, java.util.concurrent.TimeUnit.SECONDS) is java.io.InterruptedIOException)
        assertEquals(0, output.size())

        val next = SafTransfer()
        next.useProviderStream("next".byteInputStream()) { next.copy(it, output) }
        assertEquals("next", output.toString("UTF-8"))
    }

    @Test
    fun blockedProviderCancellationAndStreamCloseCanProceedIndependently() {
        for (blockProvider in listOf(true, false)) {
            val release = java.util.concurrent.CountDownLatch(1)
            val blocked = java.util.concurrent.CountDownLatch(1)
            val otherFinished = java.util.concurrent.CountDownLatch(1)
            val streamInUse = java.util.concurrent.CountDownLatch(1)
            fun action(isProvider: Boolean) {
                if (blockProvider == isProvider) {
                    blocked.countDown()
                    release.await()
                } else {
                    otherFinished.countDown()
                }
            }
            val transfer = SafTransfer(cancelProvider = { action(true) })
            val stream = java.io.Closeable { action(false) }
            val worker = java.util.concurrent.FutureTask {
                transfer.useProviderStream(stream) {
                    streamInUse.countDown()
                    release.await()
                }
            }
            Thread(worker).start()
            try {
                assertTrue(streamInUse.await(5, java.util.concurrent.TimeUnit.SECONDS))
                transfer.cancel()
                assertTrue(blocked.await(5, java.util.concurrent.TimeUnit.SECONDS))
                assertTrue(otherFinished.await(5, java.util.concurrent.TimeUnit.SECONDS))
            } finally {
                release.countDown()
                worker.get(5, java.util.concurrent.TimeUnit.SECONDS)
            }
        }
    }

    @Test
    fun backgroundRetainsActivityButOldCallbacksCannotClearReplacement() {
        val state = ActivityLifecycleState<Any>()
        val old = Any()
        state.created(old)
        assertTrue(state.started(old))
        state.stopped(old)
        assertFalse(state.foreground)
        assertSame(old, state.current)

        val replacement = Any()
        state.created(replacement)
        assertTrue(state.started(replacement))
        state.stopped(old)
        assertFalse(state.destroyed(old))
        assertFalse(state.started(old))
        assertTrue(state.foreground)
        assertSame(replacement, state.current)
        assertTrue(state.destroyed(replacement))
        assertFalse(state.foreground)
        assertNull(state.current)
    }

    @Test
    fun liveOlderActivityCanBecomeCurrentAgainWhenItResumes() {
        val state = ActivityLifecycleState<Any>()
        val older = Any()
        val newer = Any()
        state.created(older)
        state.started(older)
        state.stopped(older)
        state.created(newer)
        state.started(newer)

        assertFalse(state.started(older))
        assertTrue(state.resumed(older))
        state.stopped(newer)
        assertFalse(state.destroyed(newer))
        assertSame(older, state.current)
        assertTrue(state.foreground)
        assertFalse(state.resumed(newer))
        assertTrue(state.hasLiveActivities)
        assertTrue(state.destroyed(older))
        assertFalse(state.hasLiveActivities)
    }

    @Test
    fun lastActivityReleasesDownloadOwnershipUnlessAReplacementIsExpected() {
        val state = ActivityLifecycleState<Any>()
        val older = Any()
        val newer = Any()
        state.created(older)
        state.created(newer)
        state.destroyed(newer)
        assertEquals(DownloadOwner.ACTIVITY, state.downloadOwner(changingConfigurations = false))

        // Even if the current reference was cleared first, the final destruction ends ownership.
        assertFalse(state.destroyed(older))
        assertEquals(DownloadOwner.NONE, state.downloadOwner(changingConfigurations = false))
        assertEquals(DownloadOwner.RECREATING, state.downloadOwner(changingConfigurations = true))
        state.created(Any())
        assertEquals(DownloadOwner.ACTIVITY, state.downloadOwner(changingConfigurations = true))
    }

    @Test
    fun completionOccursOnceAtTheSuccessfulLastDownload() {
        val state = DownloadStatusState()
        assertEquals(Change.STOPPED, state.update(0, "", 0, 0, notifyCompleted = true))
        assertEquals(Change.STARTED, state.update(2, "fast", 7, 10, notifyCompleted = false))
        assertEquals(Change.PROGRESS, state.update(1, "fast", 8, 10, notifyCompleted = true))
        assertEquals(Change.COMPLETED, state.update(0, "", 0, 0, notifyCompleted = true))
        assertNull(state.progress)
        assertEquals(Change.UNCHANGED, state.update(0, "", 0, 0, notifyCompleted = true))
    }

    @Test
    fun interruptedAndClearedBatchesDoNotReportCompletion() {
        val state = DownloadStatusState()
        assertEquals(Change.STARTED, state.update(1, "", 0, 0, notifyCompleted = false))
        assertEquals(Change.STOPPED, state.update(0, "", 0, 0, notifyCompleted = false))
        assertEquals(Change.UNCHANGED, state.update(0, "", 0, 0, notifyCompleted = true))

        assertEquals(Change.STARTED, state.update(1, "", 0, 0, notifyCompleted = false))
        state.reset()
        assertEquals(Change.STOPPED, state.update(0, "", 0, 0, notifyCompleted = true))
    }

    @Test
    fun progressUsesFallbackWhenBackgroundedWithoutAService() {
        val state = DownloadStatusState()
        state.update(1, "s".repeat(81), -1, -2, notifyCompleted = false)
        assertEquals(DownloadProgress(1, "s".repeat(80), 0, 0), state.progress)
        assertEquals(Presentation.FALLBACK_NOTIFICATION, state.presentation(foreground = false, serviceRunning = false))
        assertEquals(Presentation.START_SERVICE, state.presentation(foreground = true, serviceRunning = false))
        assertEquals(Presentation.FOREGROUND_NOTIFICATION, state.presentation(foreground = false, serviceRunning = true))
    }

    @Test
    fun duplicateSnapshotCanRestoreAnOngoingNotificationOnlyWhenMissing() {
        val state = DownloadStatusState()
        assertFalse(state.needsOngoingNotification { false })
        state.update(1, "", 0, 0, notifyCompleted = false)
        assertEquals(Change.UNCHANGED, state.update(1, "", 0, 0, notifyCompleted = false))
        assertTrue(state.needsOngoingNotification { false })
        assertFalse(state.needsOngoingNotification { true })
        state.serviceStartPending = true
        assertFalse(state.needsOngoingNotification { false })
    }

    @Test
    fun queuedServiceStartReadsLatestBatchAfterRapidStopAndRestart() {
        val state = DownloadStatusState()
        state.update(2, "", 1, 10, notifyCompleted = false)
        state.serviceStartPending = true
        state.reset()
        assertNull(state.progress)
        state.update(1, "", 9, 10, notifyCompleted = false)
        assertEquals(Presentation.WAIT, state.presentation(foreground = true, serviceRunning = false))
        assertEquals(DownloadProgress(1, "", 9, 10), state.progress)
        state.serviceStartPending = false
        assertEquals(Presentation.FOREGROUND_NOTIFICATION, state.presentation(foreground = true, serviceRunning = true))
        state.update(0, "", 0, 0, notifyCompleted = false)
        assertEquals(Presentation.WAIT, state.presentation(foreground = true, serviceRunning = true))
    }

    @Test
    fun coldAndWarmOpensAreDeliveredInArrivalOrderIncludingRepeatedUris() {
        val queue = ExternalOpenQueue<String, String, Any>()
        val receiver = Any()
        queue.enqueue(ExternalOpenQueue.Request("cold", "same.cbz"))
        queue.attach(receiver)
        assertNull(queue.beginCopy())
        queue.markReady(receiver)
        val first = checkNotNull(queue.beginCopy())
        queue.enqueue(ExternalOpenQueue.Request("warm", "same.cbz"))
        assertEquals(listOf("same.cbz", "same.cbz"), queue.pendingRequests().map { it.source })
        assertNull(queue.beginCopy())
        queue.finishCopy(first, "staged/cold.cbz")
        val firstDelivery = checkNotNull(queue.beginDelivery())
        assertEquals("cold", firstDelivery.request.id)
        // Dispatch can run before the asynchronous import has even opened the staged file.
        assertEquals(listOf("cold", "warm"), queue.pendingRequests().map { it.id })
        assertNull(queue.beginCopy())
        assertNull(queue.beginDelivery())
        assertSame(firstDelivery, queue.acknowledgeDiscard(receiver, firstDelivery.id))

        val second = checkNotNull(queue.beginCopy())
        assertEquals("warm", second.id)
        queue.finishCopy(second, "staged/warm.cbz")
        val secondDelivery = checkNotNull(queue.beginDelivery())
        assertSame(secondDelivery, queue.acknowledgeDiscard(receiver, secondDelivery.id))
        assertTrue(queue.pendingRequests().isEmpty())
    }

    @Test
    fun inFlightCopySurvivesReplacementAndWaitsForTheNewListener() {
        val queue = ExternalOpenQueue<String, String, Any>()
        val old = Any()
        val replacement = Any()
        queue.attach(old)
        queue.markReady(old)
        queue.enqueue(ExternalOpenQueue.Request("id", "book.cbz"))
        val request = checkNotNull(queue.beginCopy())
        queue.attach(replacement)
        queue.detach(old)
        queue.markReady(old)
        queue.finishCopy(request, "staged/book.cbz")
        assertNull(queue.beginDelivery())

        queue.markReady(replacement)
        assertNull(queue.beginCopy())
        val delivery = checkNotNull(queue.beginDelivery())
        assertSame(replacement, delivery.receiver)
        assertSame(request, delivery.request)
        assertEquals("staged/book.cbz", delivery.payload)
    }

    @Test
    fun detachInvalidatesCallbacksAndReplacementReusesStagingUntilItsOwnAck() {
        val queue = ExternalOpenQueue<String, String, Any>()
        val old = Any()
        val replacement = Any()
        queue.attach(old)
        queue.markReady(old)
        queue.enqueue(ExternalOpenQueue.Request("id", "book.cbz"))
        queue.finishCopy(checkNotNull(queue.beginCopy()), "staged/book.cbz")
        val oldDelivery = checkNotNull(queue.beginDelivery())
        queue.detach(old)
        assertNull(queue.acknowledgeDiscard(old, oldDelivery.id))
        assertFalse(queue.rejectDelivery(oldDelivery))
        assertEquals(listOf("book.cbz"), queue.pendingRequests().map { it.source })
        queue.attach(replacement)
        queue.markReady(replacement)
        val retry = checkNotNull(queue.beginDelivery())
        assertSame(oldDelivery.request, retry.request)
        assertEquals(oldDelivery.payload, retry.payload)
        assertFalse(oldDelivery.id == retry.id)
        assertNull(queue.acknowledgeDiscard(old, oldDelivery.id))
        assertNull(queue.acknowledgeDiscard(old, retry.id))
        assertNull(queue.acknowledgeDiscard(replacement, oldDelivery.id))
        assertFalse(queue.rejectDelivery(oldDelivery))
        assertSame(retry, queue.acknowledgeDiscard(replacement, retry.id))
        assertNull(queue.acknowledgeDiscard(replacement, retry.id))
        assertTrue(queue.pendingRequests().isEmpty())
    }

    @Test
    fun reattachingSameReceiverRequiresANewAckForItsReplay() {
        val queue = ExternalOpenQueue<String, String, Any>()
        val old = Any()
        val replacement = Any()
        queue.attach(old)
        queue.markReady(old)
        queue.enqueue(ExternalOpenQueue.Request("id", "book.cbz"))
        queue.finishCopy(checkNotNull(queue.beginCopy()), "staged/book.cbz")
        val oldDelivery = checkNotNull(queue.beginDelivery())
        queue.attach(replacement)

        assertFalse(queue.rejectDelivery(oldDelivery))
        assertNull(queue.acknowledgeDiscard(old, oldDelivery.id))
        queue.attach(old)
        queue.markReady(old)
        val replay = checkNotNull(queue.beginDelivery())
        assertNull(queue.acknowledgeDiscard(old, oldDelivery.id))
        assertSame(replay, queue.acknowledgeDiscard(old, replay.id))
    }

    @Test
    fun sameWebViewReplaysForNewPagesAndWaitsIfNoListenerAccepts() {
        val queue = ExternalOpenQueue<String, String, Any>()
        val view = Any()
        assertTrue(queue.attach(view))
        queue.markReady(view, "first")
        queue.enqueue(ExternalOpenQueue.Request("head", "book.cbz"))
        queue.enqueue(ExternalOpenQueue.Request("tail", "next.cbz"))
        queue.finishCopy(checkNotNull(queue.beginCopy()), "staged/book.cbz")
        val first = checkNotNull(queue.beginDelivery())
        queue.confirmDelivery(first, accepted = true)
        assertFalse(queue.attach(view))
        assertNull(queue.beginDelivery())

        queue.markReady(view, "second")
        val second = checkNotNull(queue.beginDelivery())
        assertEquals("second", second.pageId)
        assertFalse(first.id == second.id)
        queue.confirmDelivery(first, accepted = false)
        assertNull(queue.acknowledgeDiscard(view, first.id))
        var currentAckReached = false
        queue.acknowledgeDiscard(view, second.id) {
            currentAckReached = true
            false
        }
        assertTrue(currentAckReached)
        queue.confirmDelivery(second, accepted = false)
        assertNull(queue.acknowledgeDiscard(view, second.id))
        assertNull(queue.beginDelivery())
        assertEquals(listOf("head", "tail"), queue.pendingRequests().map { it.id })

        queue.markReady(view, "third")
        val third = checkNotNull(queue.beginDelivery())
        assertEquals("staged/book.cbz", third.payload)
        queue.confirmDelivery(second, accepted = true)
        assertSame(third, queue.acknowledgeDiscard(view, third.id))
        assertEquals("tail", queue.beginCopy()?.id)
    }

    @Test
    fun durableCompletionBlocksOldBundleReplayUntilTheSnapshotExpires() {
        val directory = files.newFolder()
        val window = ExternalOpenCompletions.RESTORE_WINDOW_MS
        val savedAt = window * 2
        val oldBundleUntil = savedAt + window
        val newerBundleUntil = oldBundleUntil + 2
        val completedAt = savedAt + 3
        val keepUntil = completedAt + window
        val queue = ExternalOpenQueue<String, String, Any>()
        val view = Any()
        queue.attach(view)
        queue.markReady(view)
        queue.enqueue(ExternalOpenQueue.Request("done", "book.cbz"))
        queue.finishCopy(checkNotNull(queue.beginCopy()), "staged/book.cbz")
        val delivery = checkNotNull(queue.beginDelivery())
        assertNull(queue.acknowledgeDiscard(view, delivery.id) { false })
        assertEquals("done", queue.pendingRequests().single().id)
        assertSame(delivery, queue.acknowledgeDiscard(view, delivery.id) {
            ExternalOpenCompletions(directory).record(it.id, oldBundleUntil, completedAt)
            true
        })

        val restored = ExternalOpenCompletions(directory)
        val completed = restored.read(oldBundleUntil - 1)
        assertFalse(ExternalOpenCompletions.canRestore("done", oldBundleUntil, oldBundleUntil - 1, completed))
        assertTrue(ExternalOpenCompletions.canRestore("pending", oldBundleUntil, oldBundleUntil - 1, completed))
        assertFalse(ExternalOpenCompletions.canRestore("done", newerBundleUntil, oldBundleUntil, restored.read(oldBundleUntil)))
        assertTrue(restored.read(keepUntil).isEmpty())
        assertTrue(directory.listFiles().orEmpty().isEmpty())
        assertFalse(ExternalOpenCompletions.canRestore("done", newerBundleUntil, keepUntil, emptySet()))
    }

    @Test
    fun rejectionMovesToNextRequestAndAckWinsOverLateEvaluationFailure() {
        val queue = ExternalOpenQueue<String, String, Any>()
        val receiver = Any()
        queue.attach(receiver)
        queue.markReady(receiver)
        queue.enqueue(ExternalOpenQueue.Request("id", "book.cbz"))
        queue.enqueue(ExternalOpenQueue.Request("next", "next.cbz"))
        assertNull(queue.acknowledgeDiscard(receiver, "id"))
        queue.finishCopy(checkNotNull(queue.beginCopy()), "staged/book.cbz")
        val rejected = checkNotNull(queue.beginDelivery())
        assertTrue(queue.rejectDelivery(rejected))

        val next = checkNotNull(queue.beginCopy())
        assertEquals("next", next.id)
        queue.finishCopy(next, "staged/next.cbz")
        val delivered = checkNotNull(queue.beginDelivery())
        assertSame(delivered, queue.acknowledgeDiscard(receiver, delivered.id))
        assertFalse(queue.rejectDelivery(delivered))
        assertTrue(queue.pendingRequests().isEmpty())
    }

    @Test
    fun restoreOnlyReusesACommittedCbzFile() {
        val directory = files.newFolder()
        directory.resolve(".part-unfinished").writeText("partial")
        assertNull(reusableExternalCopy(directory))

        val committed = directory.resolve("book.CBZ")
        committed.writeText("committed")
        assertEquals(committed, reusableExternalCopy(directory))
        directory.resolve("extra.cbz").writeText("ambiguous")
        assertNull(reusableExternalCopy(directory))
    }

    @Test
    fun reconstructedPickerStartsUnlockedAndIgnoresThePreviousResult() {
        val original = SafPickerRequests<String>()
        val oldCode = checkNotNull(original.begin("old"))
        assertNull(original.begin("other"))

        val replacement = SafPickerRequests<String>()
        replacement.restoreNextCode(original.nextCode)
        val newCode = checkNotNull(replacement.begin("new"))
        assertNull(replacement.take(oldCode))
        assertEquals("new", replacement.current)
        assertEquals("new", replacement.take(newCode))
        assertNull(replacement.current)
    }

    @Test
    fun suppressedForegroundServiceFallsBackUntilBatchEndsOrResets() {
        val state = DownloadStatusState()
        assertEquals(Change.STARTED, state.update(2, "1 MB/s", 1, 10, notifyCompleted = false))
        assertEquals(Presentation.START_SERVICE, state.presentation(foreground = true, serviceRunning = false))

        state.foregroundServiceSuppressed = true
        assertEquals(Presentation.FALLBACK_NOTIFICATION, state.presentation(foreground = true, serviceRunning = false))
        assertEquals(Change.PROGRESS, state.update(2, "2 MB/s", 2, 10, notifyCompleted = false))
        assertEquals(Presentation.FALLBACK_NOTIFICATION, state.presentation(foreground = true, serviceRunning = false))

        assertEquals(Change.STOPPED, state.update(0, "", 0, 0, notifyCompleted = false))
        assertFalse(state.foregroundServiceSuppressed)
        assertEquals(Change.STARTED, state.update(1, "1 MB/s", 0, 5, notifyCompleted = false))
        assertEquals(Presentation.START_SERVICE, state.presentation(foreground = true, serviceRunning = false))

        state.foregroundServiceSuppressed = true
        assertEquals(Change.COMPLETED, state.update(0, "", 0, 0, notifyCompleted = true))
        assertFalse(state.foregroundServiceSuppressed)
        assertEquals(Change.STARTED, state.update(1, "1 MB/s", 0, 3, notifyCompleted = false))
        assertEquals(Presentation.START_SERVICE, state.presentation(foreground = true, serviceRunning = false))

        state.foregroundServiceSuppressed = true
        state.reset()
        assertFalse(state.foregroundServiceSuppressed)
        assertEquals(Change.STARTED, state.update(1, "1 MB/s", 0, 2, notifyCompleted = false))
        assertEquals(Presentation.START_SERVICE, state.presentation(foreground = true, serviceRunning = false))

        // Late foreground failure arriving while progress is null must not suppress the next batch.
        assertEquals(Change.STOPPED, state.update(0, "", 0, 0, notifyCompleted = false))
        assertNull(state.progress)
        state.foregroundServiceSuppressed = true
        assertEquals(Change.STARTED, state.update(1, "1 MB/s", 0, 4, notifyCompleted = false))
        assertFalse(state.foregroundServiceSuppressed)
        assertEquals(Presentation.START_SERVICE, state.presentation(foreground = true, serviceRunning = false))
    }

    @Test
    fun discardCompletionRetriesAfterReleasingStagingAndStillDequeuesOnPersistentFailure() {
        val queue = ExternalOpenQueue<String, String, Any>()
        val receiver = Any()
        queue.attach(receiver)
        queue.markReady(receiver)
        queue.enqueue(ExternalOpenQueue.Request("head", "first.cbz"))
        queue.enqueue(ExternalOpenQueue.Request("tail", "second.cbz"))
        queue.finishCopy(checkNotNull(queue.beginCopy()), "staged/first.cbz")
        val firstDelivery = checkNotNull(queue.beginDelivery())

        var releasedBeforeRetry = false
        var recordAttempts = 0
        var retryFailureNotified = false
        val consumed = queue.acknowledgeDiscard(receiver, firstDelivery.id) {
            recordDiscardCompletionWithRetry(
                record = {
                    recordAttempts++
                    if (!releasedBeforeRetry) throw java.io.IOException("ENOSPC")
                },
                releaseStagingSync = { releasedBeforeRetry = true },
                onRetryFailure = { retryFailureNotified = true },
            )
            true
        }
        assertSame(firstDelivery, consumed)
        assertEquals(2, recordAttempts)
        assertTrue(releasedBeforeRetry)
        assertFalse(retryFailureNotified)

        val second = checkNotNull(queue.beginCopy())
        assertEquals("tail", second.id)
        queue.finishCopy(second, "staged/second.cbz")
        val secondDelivery = checkNotNull(queue.beginDelivery())
        var persistentAttempts = 0
        var persistentReleased = false
        var persistentFailures = 0
        val secondConsumed = queue.acknowledgeDiscard(receiver, secondDelivery.id) {
            recordDiscardCompletionWithRetry(
                record = {
                    persistentAttempts++
                    throw java.io.IOException("Read-only fs")
                },
                releaseStagingSync = { persistentReleased = true },
                onRetryFailure = { persistentFailures++ },
            )
            true
        }
        assertSame(secondDelivery, secondConsumed)
        assertEquals(2, persistentAttempts)
        assertTrue(persistentReleased)
        assertEquals(1, persistentFailures)
        assertTrue(queue.pendingRequests().isEmpty())
    }

    @Test
    fun escapeJsonForJsEscapesLineAndParagraphSeparators() {
        val raw = "{\"path\":\"a\u2028b\u2029c\"}"
        assertEquals("{\"path\":\"a\\u2028b\\u2029c\"}", escapeJsonForJs(raw))
        assertEquals("{\"path\":\"plain.cbz\"}", escapeJsonForJs("{\"path\":\"plain.cbz\"}"))
    }

    @Test
    fun safeFileNameStripsControlCharsLeadingDotsAndRespectsUtf8ByteLimit() {
        assertEquals("manga", safeFileName(".manga"))
        assertEquals("Vol.01.5.cbz", safeFileName("..Vol.01\u0000\u001F.5.CBZ"))
        assertEquals("file", safeFileName("...\u0007\u007F"))

        // 3 字节中文字符 + .cbz 后缀：截断后总 UTF-8 字节数不超过 180 且保留后缀
        val longCjk = "漫".repeat(80) + ".cbz"
        val truncatedCjk = safeFileName(longCjk)
        assertTrue(truncatedCjk.endsWith(".cbz"))
        assertTrue(truncatedCjk.toByteArray(Charsets.UTF_8).size <= 180)
        assertEquals(58, truncatedCjk.removeSuffix(".cbz").length)

        // 4 字节 Emoji 代理对：不能在高低代理中间切裂，保持合法 UTF-8
        val longEmoji = "\uD83D\uDCDA".repeat(60) + ".cbz"
        val truncatedEmoji = safeFileName(longEmoji)
        assertTrue(truncatedEmoji.endsWith(".cbz"))
        assertTrue(truncatedEmoji.toByteArray(Charsets.UTF_8).size <= 180)
        assertFalse(truncatedEmoji.any { Character.isHighSurrogate(it) && !truncatedEmoji.contains('\uDCDA') })
    }

    @Test
    fun computeEffectiveMeteredProtectsWifiOnlyUnderVpnHandoverAndDisconnects() {
        // 1. Validated home Wi-Fi + standby cellular under VPN -> NOT metered (false)
        assertFalse(
            computeEffectiveMetered(
                hasActiveNetwork = true,
                isVpn = true,
                defaultNotMetered = true,
                fallbackManagerMetered = false,
                previousMetered = null,
                physicals = listOf(
                    TrackedPhysicalNetwork("wifi", validated = true, notMetered = true),
                    TrackedPhysicalNetwork("cell", validated = true, notMetered = false),
                ),
            ),
        )

        // 2. Wi-Fi just dropped during VPN handover (physicalNetworks momentarily empty) -> metered (true, fail-closed)
        assertTrue(
            computeEffectiveMetered(
                hasActiveNetwork = true,
                isVpn = true,
                defaultNotMetered = true,
                fallbackManagerMetered = false,
                previousMetered = false,
                physicals = emptyList(),
            ),
        )

        // 3. Unvalidated captive-portal Wi-Fi + active metered cellular under VPN -> metered (true)
        assertTrue(
            computeEffectiveMetered(
                hasActiveNetwork = true,
                isVpn = true,
                defaultNotMetered = true,
                fallbackManagerMetered = false,
                previousMetered = false,
                physicals = listOf(
                    TrackedPhysicalNetwork("wifi", validated = false, notMetered = true),
                    TrackedPhysicalNetwork("cell", validated = false, notMetered = false),
                ),
            ),
        )

        // 4. Elevator disconnect (hasActiveNetwork = false) preserves previous metered state instead of falsely unpausing
        assertTrue(
            computeEffectiveMetered(
                hasActiveNetwork = false,
                isVpn = false,
                defaultNotMetered = null,
                fallbackManagerMetered = false,
                previousMetered = true,
                physicals = emptyList(),
            ),
        )
    }

    @Test
    fun fnv1a64MatchesRustHashNetworkKeyFormat() {
        val hash = NativeRuntimeBridge.fnv1a64("wifi-1")
        val formatted = java.lang.String.format(java.util.Locale.ROOT, "nk:%016x", hash)
        assertEquals("nk:5fa5362be7a8b70a", formatted)
    }

    @Test
    fun syncBackgroundActiveCountRefreshesChangedChapterCountAndClearsStalePageMetrics() {
        val state = DownloadStatusState()
        assertFalse(state.syncBackgroundActiveCount(3))

        assertEquals(Change.STARTED, state.update(5, "4.20MB/s", 12, 30, notifyCompleted = false))
        // Unchanged active count keeps existing progress snapshot untouched
        assertFalse(state.syncBackgroundActiveCount(5))
        assertEquals(DownloadProgress(5, "4.20MB/s", 12, 30), state.progress)

        // Non-positive counts are handled by finishFromBackground, not syncBackgroundActiveCount
        assertFalse(state.syncBackgroundActiveCount(0))
        assertFalse(state.syncBackgroundActiveCount(-1))

        // Background chapter completion or native cancel updates active count and clears stale foreground metrics
        assertTrue(state.syncBackgroundActiveCount(3))
        assertEquals(DownloadProgress(3, "", 0, 0), state.progress)
    }

    @Test
    fun monotonicSeqGateSerializesConcurrentAllocationSoOlderThreadNeverOverwritesNewerTicket() {
        val gate = MonotonicSeqGate()
        gate.activate()

        val firstAllocated = java.util.concurrent.CountDownLatch(1)
        val secondFinished = java.util.concurrent.CountDownLatch(1)
        val secondTicketRef = java.util.concurrent.atomic.AtomicReference<MonotonicSeqGate.Ticket?>()

        val secondThread = Thread {
            assertTrue(firstAllocated.await(5, java.util.concurrent.TimeUnit.SECONDS))
            secondTicketRef.set(gate.nextTicket())
            secondFinished.countDown()
        }
        secondThread.start()

        val firstTicket = checkNotNull(
            gate.nextTicket {
                firstAllocated.countDown()
                // Hold inside critical section briefly to verify secondThread blocks until lastLocalSeq is written
                Thread.sleep(25)
            },
        )
        assertTrue(secondFinished.await(5, java.util.concurrent.TimeUnit.SECONDS))
        secondThread.join(5_000)

        val secondTicket = checkNotNull(secondTicketRef.get())
        assertTrue(secondTicket.seq > firstTicket.seq)
        assertFalse(gate.isCurrent(firstTicket))
        assertTrue(gate.isCurrent(secondTicket))

        gate.deactivate()
        assertFalse(gate.isCurrent(secondTicket))
        assertNull(gate.nextTicket())
    }

    @Test
    fun externalProviderCheckAllowsCrossProfileGrantedUrisWhileBlockingSelfConfusedDeputy() {
        val ownPkg = "com.joymanga.app"
        val ownUid = 10234

        // Normal external file manager in same profile with granted read permission -> allowed
        assertTrue(
            isExternalProviderAllowed(
                authority = "com.android.externalstorage.documents",
                ownPackageName = ownPkg,
                ownUid = ownUid,
                resolvedProviderPackageName = "com.android.externalstorage",
                resolvedProviderUid = 10055,
                uriReadPermissionGranted = true,
            ),
        )

        // Cross-profile (Work Profile / Android 15 Private Space / Dual-App) where provider resolves to null
        // in current profile, but kernel URI grant is valid -> allowed
        assertTrue(
            isExternalProviderAllowed(
                authority = "0@ru.zdevs.zarchiver.provider",
                ownPackageName = ownPkg,
                ownUid = ownUid,
                resolvedProviderPackageName = null,
                resolvedProviderUid = null,
                uriReadPermissionGranted = true,
            ),
        )

        // Cross-profile without URI grant -> rejected
        assertFalse(
            isExternalProviderAllowed(
                authority = "0@ru.zdevs.zarchiver.provider",
                ownPackageName = ownPkg,
                ownUid = ownUid,
                resolvedProviderPackageName = null,
                resolvedProviderUid = null,
                uriReadPermissionGranted = false,
            ),
        )

        // Confused-deputy attacks targeting own package, own UID, or cross-user own authority prefix -> rejected
        assertFalse(
            isExternalProviderAllowed(
                authority = "com.joymanga.app.provider",
                ownPackageName = ownPkg,
                ownUid = ownUid,
                resolvedProviderPackageName = ownPkg,
                resolvedProviderUid = ownUid,
                uriReadPermissionGranted = true,
            ),
        )
        assertFalse(
            isExternalProviderAllowed(
                authority = "0@com.joymanga.app.androidx-startup",
                ownPackageName = ownPkg,
                ownUid = ownUid,
                resolvedProviderPackageName = null,
                resolvedProviderUid = null,
                uriReadPermissionGranted = true,
            ),
        )
        assertFalse(
            isExternalProviderAllowed(
                authority = "shared.uid.authority",
                ownPackageName = ownPkg,
                ownUid = ownUid,
                resolvedProviderPackageName = "other.pkg.same.uid",
                resolvedProviderUid = ownUid,
                uriReadPermissionGranted = true,
            ),
        )
        assertFalse(
            isExternalProviderAllowed(
                authority = "0@   ",
                ownPackageName = ownPkg,
                ownUid = ownUid,
                resolvedProviderPackageName = null,
                resolvedProviderUid = null,
                uriReadPermissionGranted = true,
            ),
        )
    }
}
