package dev.orbit.mobile

import android.app.Application
import android.os.Build
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import dev.orbit.core.ConnectionPhase
import dev.orbit.core.ConnectionProblem
import dev.orbit.core.ConnectionState
import dev.orbit.core.HostInfo
import dev.orbit.core.OrbitCore
import dev.orbit.core.ThreadRow
import dev.orbit.core.connectionUpdates
import dev.orbit.core.newCacheKey
import dev.orbit.core.threadUpdates
import dev.orbit.core.timelineUpdates
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * The app's state, fed by the Rust core's streams. Each stream is a Flow
 * collected on the main thread, in order; every one starts with the
 * current state.
 */
class AppViewModel(application: Application) : AndroidViewModel(application) {
    private val list = ThreadListState()

    var hosts by mutableStateOf<List<HostInfo>>(emptyList())
        private set
    var connection by mutableStateOf(ConnectionState(null, ConnectionPhase.OFFLINE, "", ConnectionProblem.NONE, ""))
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
        OrbitCore(dir, CacheKey.get(application, ::newCacheKey))
    } catch (e: Exception) {
        error = e.message
        null
    }

    init {
        hosts = core?.hosts().orEmpty()
        core?.let(::listen)
    }

    private fun listen(core: OrbitCore) {
        viewModelScope.launch {
            core.connectionUpdates().collect { state ->
                connection = state
                if (state.phase == ConnectionPhase.CONNECTED) hosts = core.hosts()
            }
        }
        viewModelScope.launch {
            core.threadUpdates().collect { diff ->
                list.apply(diff)
                threads = list.threads
                fromCache = list.fromCache
            }
        }
        viewModelScope.launch {
            // The timeline screen reads these (M2).
            core.timelineUpdates().collect { }
        }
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
        viewModelScope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching {
                    core.pair(addressOrLink, code, Build.MODEL ?: "Android") { digits ->
                        viewModelScope.launch { pairingDigits = digits }
                    }
                }
            }
            pairing = false
            pairingDigits = null
            result.onSuccess { host ->
                hosts = core.hosts()
                connect(host)
            }.onFailure { error = it.message }
        }
    }

    fun ping() {
        val core = core ?: return
        viewModelScope.launch {
            pingMs = withContext(Dispatchers.IO) { runCatching { core.ping() }.getOrNull() }
        }
    }

    fun reconnectNow() = core?.reconnectNow()

    /** No connection while in the background; back on return. */
    fun suspend() = core?.suspend()
    fun resume() = core?.resume()

    override fun onCleared() {
        core?.close()
    }
}
