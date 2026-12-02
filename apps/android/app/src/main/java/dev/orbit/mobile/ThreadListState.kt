package dev.orbit.mobile

import uniffi.orbit_mobile.ProjectRow
import uniffi.orbit_mobile.ThreadListDiff
import uniffi.orbit_mobile.ThreadRow
import uniffi.orbit_mobile.ThreadSection

/**
 * The thread list as the app shows it, kept current by the core's diffs:
 * rows by id, then sorted by section (most urgent first) and newest first.
 * Pure logic, so it is unit-tested on the JVM.
 */
class ThreadListState {
    private val rows = LinkedHashMap<ULong, ThreadRow>()
    var projects: List<ProjectRow> = emptyList()
        private set
    var threads: List<ThreadRow> = emptyList()
        private set
    var fromCache = false
        private set

    fun apply(diff: ThreadListDiff) {
        if (diff.reset) rows.clear()
        diff.removed.forEach { rows.remove(it) }
        diff.upserted.forEach { rows[it.id] = it }
        diff.projects?.let { projects = it }
        fromCache = diff.fromCache
        threads = rows.values.sortedWith(displayOrder)
    }

    fun clear() {
        rows.clear()
        threads = emptyList()
        projects = emptyList()
    }

    companion object {
        val displayOrder: Comparator<ThreadRow> =
            compareBy<ThreadRow> { it.section.ordinal }
                .thenByDescending { it.updatedMs }
                .thenByDescending { it.id }

        fun title(section: ThreadSection): String = when (section) {
            ThreadSection.NEEDS_YOU -> "Needs you"
            ThreadSection.WORKING -> "Working"
            ThreadSection.PINNED -> "Pinned"
            ThreadSection.ACTIVE -> "Active"
            ThreadSection.SNOOZED -> "Snoozed"
            ThreadSection.SETTLED -> "Settled"
        }
    }
}
