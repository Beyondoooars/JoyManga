package com.joymanga.app

import com.joymanga.app.DownloadStatusState.Change
import com.joymanga.app.DownloadStatusState.Presentation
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
}
