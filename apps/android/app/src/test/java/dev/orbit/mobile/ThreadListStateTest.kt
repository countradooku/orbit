@file:OptIn(ExperimentalUnsignedTypes::class)

package dev.orbit.mobile

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import dev.orbit.core.ThreadGlyph
import dev.orbit.core.ThreadListDiff
import dev.orbit.core.ThreadRow
import dev.orbit.core.ThreadSection

class ThreadListStateTest {
    private fun row(id: Int, title: String, section: ThreadSection, updated: Long) = ThreadRow(
        id = id.toULong(), project = null, title = title, section = section, glyph = ThreadGlyph.IDLE,
        statusLabel = "Idle", unread = false, pinned = false, pending = 0u, queued = 0u,
        updatedMs = updated.toULong(), parent = null, snoozedUntil = null,
    )

    @Test
    fun diffsKeepTheListInDisplayOrder() {
        val state = ThreadListState()
        state.apply(ThreadListDiff(true, listOf(row(1, "Old", ThreadSection.ACTIVE, 1), row(2, "New", ThreadSection.ACTIVE, 5)), ulongArrayOf(), emptyList(), true))
        assertEquals(listOf("New", "Old"), state.threads.map { it.title })
        assertTrue(state.fromCache)

        // An approval moves a thread to the top; a removal drops one.
        state.apply(ThreadListDiff(false, listOf(row(1, "Old", ThreadSection.NEEDS_YOU, 1), row(3, "Pinned", ThreadSection.PINNED, 9)), ulongArrayOf(2uL), null, false))
        assertEquals(listOf("Old", "Pinned"), state.threads.map { it.title })
        assertFalse(state.fromCache)
    }

    @Test
    fun sectionTitlesReadWell() {
        assertEquals("Needs you", ThreadListState.title(ThreadSection.NEEDS_YOU))
    }
}
