package dev.orbit.mobile

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import dev.orbit.core.ConnectionPhase
import dev.orbit.core.MobileError
import dev.orbit.core.MobileErrorKind
import dev.orbit.core.OrbitCore
import dev.orbit.core.connectionUpdates
import dev.orbit.core.inboxUpdates
import dev.orbit.core.newCacheKey
import dev.orbit.core.parsePairLink
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

/** The emulator smoke test: the Rust core loads and works on the device. */
@RunWith(AndroidJUnit4::class)
class CoreSmokeTest {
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
        OrbitCore(dir, key).use { core ->
            assertTrue(core.hosts().isEmpty())
            val host = core.addHost("10.0.2.2", "token", "Desk")
            assertEquals("ws://10.0.2.2:7840/", host.address)
            assertEquals(listOf("Desk"), core.hosts().map { it.name })
            try {
                core.addHost("https://box", "t", "")
                throw AssertionError("a non-ws address is refused")
            } catch (e: MobileError) {
                assertEquals(MobileErrorKind.INVALID, e.kind)
                assertTrue(e.message.contains("ws://"))
            }
            // The streams start with the current state.
            runBlocking {
                assertEquals(ConnectionPhase.OFFLINE, core.connectionUpdates().first().phase)
                assertTrue(core.inboxUpdates().first().items.isEmpty())
            }
        }
    }
}
