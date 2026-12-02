package dev.orbit.mobile

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.orbit_mobile.ConnectionState
import uniffi.orbit_mobile.CoreObserver
import uniffi.orbit_mobile.MobileException
import uniffi.orbit_mobile.OrbitCore
import uniffi.orbit_mobile.ThreadListDiff
import uniffi.orbit_mobile.TimelineDiff
import uniffi.orbit_mobile.newCacheKey
import uniffi.orbit_mobile.parsePairLink

/** The emulator smoke test: the Rust core loads and works on the device. */
@RunWith(AndroidJUnit4::class)
class CoreSmokeTest {
    private object Quiet : CoreObserver {
        override fun connectionChanged(state: ConnectionState) {}
        override fun threadsChanged(diff: ThreadListDiff) {}
        override fun timelineChanged(diff: TimelineDiff) {}
    }

    @Test
    fun theCoreRunsOnTheDevice() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val link = parsePairLink("orbit://pair?host=ws%3A%2F%2F10.0.2.2%3A7841%2F&code=ABCD-EFGH")
        assertEquals("ws://10.0.2.2:7841/", link?.address)
        assertNull(parsePairLink("https://example.com"))

        val key = CacheKey.get(context) { newCacheKey() }
        assertEquals(32, key.size)
        assertTrue("the same key comes back", key.contentEquals(CacheKey.get(context) { ByteArray(32) }))

        val dir = context.cacheDir.resolve("smoke-${System.nanoTime()}").path
        OrbitCore(dir, key, Quiet).use { core ->
            assertTrue(core.hosts().isEmpty())
            val host = core.addHost("10.0.2.2", "token", "Desk")
            assertEquals("ws://10.0.2.2:7840/", host.address)
            assertEquals(listOf("Desk"), core.hosts().map { it.name })
            try {
                core.addHost("https://box", "t", "")
                throw AssertionError("a non-ws address is refused")
            } catch (e: MobileException.Invalid) {
                assertTrue(e.message!!.contains("ws://"))
            }
        }
    }
}
