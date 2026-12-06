package com.gameremote.gameremote

import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * Client side of the host's PIN handshake (format: server/src/auth.rs). One per UDP socket: the host authorises each
 * source ip:port separately. It starts by doing nothing: the host answers our first packet with DENIED, which kicks it off.
 */
class Auth(private val pin: String) {
    /** "" until the host says something; "ok", "PIN required" or "wrong PIN". */
    @Volatile var status = ""
    private var lastHelloMs = 0L

    /** Feed every received packet; true if it was an auth message. [send] transmits on this socket. */
    fun handle(b: ByteArray, len: Int, send: (ByteArray) -> Unit): Boolean {
        when (b[0].toInt()) {
            14 -> if (len == 20) {
                val nonce = b.copyOfRange(4, 20)
                val mac = Mac.getInstance("HmacSHA256").apply { init(SecretKeySpec(pin.toByteArray(), "HmacSHA256")) }
                    .doFinal("gameremote-auth".toByteArray() + nonce)
                send(byteArrayOf(15, 1, 0, 0) + mac.copyOf(16))
            } else return false
            16 -> status = "ok"
            17 -> {
                if (len < 3) return true
                if (b[2].toInt() == 2) status = "wrong PIN" // sticky: retrying would only trip the host's lockout
                else if (status != "wrong PIN") {
                    if (pin.isEmpty()) { status = "PIN required"; return true }
                    val now = System.nanoTime() / 1_000_000
                    if (now - lastHelloMs > 300) { lastHelloMs = now; send(byteArrayOf(13, 1, 0, 0)) }
                }
            }
            else -> return false
        }
        return true
    }
}
