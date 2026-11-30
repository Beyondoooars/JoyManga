package com.joymanga.app

import java.util.UUID

/** Main-thread queue. A copy and its result belong to the request across WebView replacements. */
internal class ExternalOpenQueue<Source, Payload : Any, Receiver : Any> {
    data class Request<Source>(val id: String, val source: Source)
    class Delivery<Source, Payload, Receiver>(
        val request: Request<Source>,
        val payload: Payload,
        val receiver: Receiver,
    ) {
        val id: String = UUID.randomUUID().toString()
    }

    private val requests = ArrayDeque<Request<Source>>()
    private var receiver: Receiver? = null
    private var ready = false
    private var copying = false
    private var payload: Payload? = null
    private var delivery: Delivery<Source, Payload, Receiver>? = null

    fun attach(receiver: Receiver) {
        if (this.receiver === receiver) return
        this.receiver = receiver
        ready = false
        delivery = null
    }

    fun detach(receiver: Receiver) {
        if (this.receiver !== receiver) return
        this.receiver = null
        ready = false
        delivery = null
    }

    fun markReady(receiver: Receiver) {
        if (this.receiver === receiver) ready = true
    }

    fun enqueue(request: Request<Source>): Boolean {
        if (requests.any { it.id == request.id }) return false
        requests.addLast(request)
        return true
    }

    fun pendingRequests(): List<Request<Source>> = requests.toList()

    fun beginCopy(): Request<Source>? {
        if (!ready || copying || payload != null) return null
        val request = requests.firstOrNull() ?: return null
        copying = true
        return request
    }

    fun finishCopy(request: Request<Source>, payload: Payload) {
        check(copying && requests.firstOrNull() === request)
        copying = false
        this.payload = payload
    }

    fun beginDelivery(): Delivery<Source, Payload, Receiver>? {
        if (!ready || delivery != null) return null
        val receiver = receiver ?: return null
        val payload = payload ?: return null
        return Delivery(requests.first(), payload, receiver).also { delivery = it }
    }

    fun rejectDelivery(attempt: Delivery<Source, Payload, Receiver>): Boolean {
        if (delivery !== attempt) return false
        removeHead()
        return true
    }

    // The front end can finish and discard a request before WebView calls back from evaluateJavascript.
    fun acknowledgeDiscard(receiver: Receiver, id: String): Delivery<Source, Payload, Receiver>? {
        val current = delivery ?: return null
        if (current.receiver !== receiver || current.id != id) return null
        removeHead()
        return current
    }

    private fun removeHead() {
        requests.removeFirst()
        payload = null
        delivery = null
    }
}
