// Orbit's Android push shims: the UnifiedPush receiver (the default, no
// Google services needed), the optional FCM service, the notification
// buttons' receiver and the glance widget. Thin: every decision (what a
// notice says, which buttons it has, what a button answers) is made in Rust
// (crates/orbit-push-shim, liborbit_push_shim.so); these classes only hand
// bytes to it and its answers to the system.

package dev.orbit.mobile.push

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import org.json.JSONArray
import org.json.JSONObject
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** The Rust functions (JNI, `Java_dev_orbit_mobile_push_OrbitPush_*`). */
object OrbitPush {
    init {
        System.loadLibrary("orbit_push_shim")
    }

    /** What to show for a sealed blob: `orbit_relay::render::Shown` as JSON, or {"error"}. */
    @JvmStatic external fun open(key: String, device: String, host: String, blob: String): String

    /** The sealed answer for a button, or null when it answers nothing. */
    @JvmStatic external fun answer(key: String, device: String, thread: Long, request: Long, action: String, reply: String?): String?

    /** A fresh key for a host. */
    @JvmStatic external fun newKey(): String?
}

/** One host's sealing key, as the app registered it. */
data class HostKey(val key: String, val device: String, val host: String, val mailbox: String)

/**
 * The host keys, encrypted at rest with an AES key that never leaves the
 * Android Keystore. The app writes them when it registers for push.
 */
object OrbitKeys {
    private const val PREFS = "orbit_push"
    private const val ALIAS = "orbit_push_keys"

    private fun secret(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getEntry(ALIAS, null) as? KeyStore.SecretKeyEntry)?.let { return it.secretKey }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(
            KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .build(),
        )
        return generator.generateKey()
    }

    fun all(context: Context): List<HostKey> {
        val stored = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).getString("hosts", null) ?: return emptyList()
        val text = runCatching {
            val bytes = Base64.decode(stored, Base64.NO_WRAP)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, secret(), GCMParameterSpec(128, bytes.copyOfRange(0, 12)))
            String(cipher.doFinal(bytes.copyOfRange(12, bytes.size)))
        }.getOrNull() ?: return emptyList()
        val array = JSONArray(text)
        return (0 until array.length()).map {
            val o = array.getJSONObject(it)
            HostKey(o.getString("key"), o.getString("device"), o.getString("host"), o.optString("mailbox"))
        }
    }

    fun put(context: Context, hosts: List<HostKey>) {
        val array = JSONArray()
        hosts.forEach { array.put(JSONObject().put("key", it.key).put("device", it.device).put("host", it.host).put("mailbox", it.mailbox)) }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, secret())
        val sealed = cipher.iv + cipher.doFinal(array.toString().toByteArray())
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit().putString("hosts", Base64.encodeToString(sealed, Base64.NO_WRAP)).apply()
    }

    /** Opens a blob with whichever host's key it was sealed for. */
    fun open(context: Context, blob: String): Pair<JSONObject, HostKey>? {
        for (host in all(context)) {
            val shown = JSONObject(OrbitPush.open(host.key, host.device, host.host, blob))
            if (!shown.has("error")) return shown to host
        }
        return null
    }
}
