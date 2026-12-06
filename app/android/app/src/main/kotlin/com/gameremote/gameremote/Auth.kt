package com.gameremote.gameremote

import android.annotation.SuppressLint
import java.security.KeyFactory
import java.security.KeyPairGenerator
import java.security.PrivateKey
import java.security.SecureRandom
import java.security.spec.X509EncodedKeySpec
import javax.crypto.Cipher
import javax.crypto.KeyAgreement
import javax.crypto.Mac
import javax.crypto.spec.IvParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * Client side of the host's pairing-code handshake and packet encryption (wire format and reasoning: server/src/auth.rs).
 * One per UDP socket: the host keeps a separate session for each source ip:port. Nothing but handshake messages leaves
 * before the session exists; with an empty code it runs in plain mode (for a host started with GR_CODE=off).
 *
 * [sendRaw] puts bytes on this socket's wire; call [seal] for everything outgoing and [open] for everything received.
 */
@SuppressLint("NewApi") // X25519 needs API 33, ChaCha20-Poly1305 needs 28: the phone this runs on is 35
class Auth(code: String, private val tag: String, private val sendRaw: (ByteArray) -> Unit) {
    /** "" until something happens; "ok", "code required", "wrong code" or "bad code". */
    @Volatile var status = ""

    private val psk: ByteArray? = normalise(code)?.let { hkdf("gameremote-v2".toByteArray(), it, "psk".toByteArray(), 32) }
    private val plain = code.isBlank()
    private var priv: PrivateKey? = null
    private var pubA = ByteArray(0)
    private var lastHelloMs = 0L
    private var txKey: SecretKeySpec? = null
    private var rxKey: SecretKeySpec? = null
    private var ctr = 0L
    private var top = -1L
    private var seen = 0L // bit i: counter top - i seen (window of 64)
    private val enc = Cipher.getInstance("ChaCha20-Poly1305")
    private val dec = Cipher.getInstance("ChaCha20-Poly1305")

    init { if (!plain && psk == null) status = "bad code" }

    private fun nowMs() = System.nanoTime() / 1_000_000

    private fun hello() {
        val now = nowMs()
        if (psk == null || now - lastHelloMs < 300) return
        lastHelloMs = now
        val kp = KeyPairGenerator.getInstance("X25519").generateKeyPair()
        priv = kp.private
        pubA = kp.public.encoded.takeLast(32).toByteArray()
        android.util.Log.i("Auth", "$tag hello")
        sendRaw(byteArrayOf(13, 2, 0, 0) + pubA)
    }

    /** Sealed packet for [data], or null if there is no session yet (a handshake is started instead). */
    @Synchronized fun seal(data: ByteArray, len: Int = data.size): ByteArray? {
        if (plain) return data.copyOf(len)
        val k = txKey
        if (k == null) { if (status != "wrong code" && status != "bad code") hello(); return null }
        val c = ctr++
        enc.init(Cipher.ENCRYPT_MODE, k, IvParameterSpec(nonce(c)))
        enc.updateAAD(byteArrayOf(0x80.toByte()))
        val ct = enc.doFinal(data, 0, len)
        return byteArrayOf(0x80.toByte()) + le(c) + ct
    }

    /** Handles one received packet. Returns the length of the payload now in [out], or -1 if there is none (handshake, drop). */
    @Volatile var drops = 0 // sealed packets rejected (replay window or bad tag)

    @Synchronized fun open(buf: ByteArray, len: Int, out: ByteArray): Int {
        if (len < 1) return -1
        val ty = buf[0].toInt() and 0xff
        if (plain) {
            if (ty == 17 && len >= 3) { status = "code required"; return -1 }
            System.arraycopy(buf, 0, out, 0, len)
            return len
        }
        when (ty) {
            14 -> { android.util.Log.i("Auth", "$tag challenge len=$len priv=${priv != null}"); if (len == 52 && priv != null) onChallenge(buf) }
            17 -> if (len >= 3) {
                android.util.Log.i("Auth", "$tag denied code=${buf[2]}")
                if (buf[2].toInt() == 2) status = "wrong code"
                else if (status != "wrong code" && status != "bad code") { txKey = null; rxKey = null; hello() } // host lost our session
            }
            0x80 -> if (len > 25 && rxKey != null) {
                val c = readLe(buf, 1)
                if (c < 0 || (top >= 0 && c <= top && (top - c >= 64 || (seen shr (top - c).toInt()) and 1L == 1L))) { drops++; return -1 }
                dec.init(Cipher.DECRYPT_MODE, rxKey, IvParameterSpec(nonce(c)))
                dec.updateAAD(byteArrayOf(0x80.toByte()))
                val n = try { dec.doFinal(buf, 9, len - 9, out, 0) } catch (e: Exception) { android.util.Log.i("Auth", "$tag decrypt failed $e"); drops++; return -1 }
                if (top < 0 || c > top) { val sh = if (top < 0) 64 else minOf(c - top, 64L).toInt(); seen = (if (sh >= 64) 0L else seen shl sh) or 1L; top = c }
                else seen = seen or (1L shl (top - c).toInt())
                status = "ok"
                return n
            }
        }
        return -1
    }

    private fun onChallenge(buf: ByteArray) {
        val psk = psk ?: return
        val b = buf.copyOfRange(4, 36)
        val proofH = hmac(psk, "host".toByteArray() + pubA + b).copyOf(16)
        if (!java.security.MessageDigest.isEqual(proofH, buf.copyOfRange(36, 52))) { status = "wrong code"; return }
        val peer = KeyFactory.getInstance("X25519").generatePublic(X509EncodedKeySpec(X509_X25519 + b))
        val shared = KeyAgreement.getInstance("X25519").apply { init(priv); doPhase(peer, true) }.generateSecret()
        val okm = hkdf(psk, shared, "keys".toByteArray() + pubA + b, 64)
        txKey = SecretKeySpec(okm.copyOfRange(0, 32), "ChaCha20")
        rxKey = SecretKeySpec(okm.copyOfRange(32, 64), "ChaCha20")
        ctr = 0; top = -1; seen = 0
        priv = null
        android.util.Log.i("Auth", "$tag keys ready, auth sent")
        sendRaw(byteArrayOf(15, 2, 0, 0) + hmac(psk, "phone".toByteArray() + pubA + b).copyOf(16))
    }

    private companion object {
        val X509_X25519 = byteArrayOf(0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00) // SubjectPublicKeyInfo prefix
        const val ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789"

        fun normalise(code: String): ByteArray? {
            val c = code.filter { it.isLetterOrDigit() }.uppercase()
            return if (c.length == 16 && c.all { it in ALPHABET }) c.toByteArray() else null
        }

        fun hmac(key: ByteArray, data: ByteArray): ByteArray =
            Mac.getInstance("HmacSHA256").apply { init(SecretKeySpec(key, "HmacSHA256")) }.doFinal(data)

        fun hkdf(salt: ByteArray, ikm: ByteArray, info: ByteArray, len: Int): ByteArray {
            val prk = hmac(salt, ikm)
            var t = ByteArray(0)
            var out = ByteArray(0)
            var i = 1
            while (out.size < len) { t = hmac(prk, t + info + byteArrayOf(i++.toByte())); out += t }
            return out.copyOf(len)
        }

        fun le(c: Long) = ByteArray(8) { (c shr (8 * it)).toByte() }
        fun readLe(b: ByteArray, off: Int): Long { var v = 0L; for (i in 7 downTo 0) v = v shl 8 or (b[off + i].toLong() and 0xff); return v }
        fun nonce(c: Long) = ByteArray(4) + le(c)
    }
}
