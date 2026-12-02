package dev.orbit.mobile

import android.app.Application
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import kotlin.concurrent.thread
import uniffi.orbit_mobile.ConnectionPhase
import uniffi.orbit_mobile.ConnectionState
import uniffi.orbit_mobile.CoreObserver
import uniffi.orbit_mobile.HostInfo
import uniffi.orbit_mobile.OrbitCore
import uniffi.orbit_mobile.PairingListener
import uniffi.orbit_mobile.ThreadListDiff
import uniffi.orbit_mobile.ThreadRow
import uniffi.orbit_mobile.TimelineDiff
import uniffi.orbit_mobile.newCacheKey

/**
 * The app's state, fed by the Rust core's diffs. The core calls back on its
 * own thread; every change is posted to the main thread in order.
 */
class AppViewModel(application: Application) : AndroidViewModel(application) {
    private val main = Handler(Looper.getMainLooper())
    private val list = ThreadListState()

    var hosts by mutableStateOf<List<HostInfo>>(emptyList())
        private set
    var connection by mutableStateOf(ConnectionState(null, ConnectionPhase.OFFLINE, ""))
        private set
    var threads by mutableStateOf<List<ThreadRow>>(emptyList())
        private set
    var fromCache by mutableStateOf(false)
        private set
    var pingMs by mutableStateOf<ULong?>(null)
        private set
    var pairingDigits by mutableStateOf<String?>(null)
        private set
    var pairing by mutableStateOf(false)
        private set
    var error by mutableStateOf<String?>(null)

    private val core: OrbitCore? = try {
        val dir = application.filesDir.resolve("orbit").path
        OrbitCore(dir, CacheKey.get(application, ::newCacheKey), Observer())
    } catch (e: Exception) {
        error = e.message
        null
    }

    init {
        hosts = core?.hosts().orEmpty()
    }

    val currentHost: HostInfo? get() = hosts.firstOrNull { it.id == connection.hostId }

    /** Connects to the most recently used host, or pairs with `pairLink`. */
    fun start(pairLink: String?) {
        if (hosts.isEmpty() && pairLink != null) {
            pair(pairLink, "")
            return
        }
        hosts.firstOrNull()?.takeIf { connection.hostId == null }?.let(::connect)
    }

    fun connect(host: HostInfo) {
        try {
            core?.connect(host.id)
        } catch (e: Exception) {
            error = e.message
        }
    }

    /** Pairs off the main thread (it waits for the person at the host). */
    fun pair(addressOrLink: String, code: String) {
        val core = core ?: return
        pairing = true
        pairingDigits = null
        error = null
        val listener = object : PairingListener {
            override fun verify(digits: String) = main.post { pairingDigits = digits }.let { }
        }
        thread(name = "orbit-pair") {
            val result = runCatching { core.pair(addressOrLink, code, Build.MODEL ?: "Android", listener) }
            main.post {
                pairing = false
                pairingDigits = null
                result.onSuccess { host ->
                    hosts = core.hosts()
                    connect(host)
                }.onFailure { error = it.message }
            }
        }
    }

    fun ping() {
        val core = core ?: return
        thread(name = "orbit-ping") {
            val ms = runCatching { core.ping() }.getOrNull()
            main.post { pingMs = ms }
        }
    }

    fun reconnectNow() = core?.reconnectNow()

    /** No connection while in the background; back on return. */
    fun suspend() = core?.suspend()
    fun resume() = core?.resume()

    override fun onCleared() {
        core?.destroy()
    }

    private inner class Observer : CoreObserver {
        override fun connectionChanged(state: ConnectionState) {
            main.post {
                connection = state
                if (state.phase == ConnectionPhase.CONNECTED) hosts = core?.hosts().orEmpty()
            }
        }

        override fun threadsChanged(diff: ThreadListDiff) {
            main.post {
                list.apply(diff)
                threads = list.threads
                fromCache = list.fromCache
            }
        }

        override fun timelineChanged(diff: TimelineDiff) {
            // The timeline screen comes with M2.
        }
    }
}
