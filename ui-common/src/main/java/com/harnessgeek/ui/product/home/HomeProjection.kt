package com.harnessgeek.ui.product.home

/**
 * What Home's status card says once the Runtime is ready: usable, unless something still needs the
 * user or a step is still being determined.
 */
enum class HomeUsability { Usable, NeedsAttention, Checking }

/** The `ui.product.v1` Home update slot; UpdateManager owns `newer_version_available`. */
data class HomeUpdateSlot(
    val newerVersionAvailable: Boolean,
    val componentMismatch: Boolean,
) {
    val visible: Boolean get() = newerVersionAvailable || componentMismatch
}

object HomeProjection {
    const val TASK_PAGE_LIMIT = 500
    /** Ended Tasks Home lists below the running ones, newest first. */
    const val ENDED_TASK_LIMIT = 50

    /** S-UI-017: a count equal to its one bounded page limit renders as `<limit>+`. */
    fun countLabel(count: Int, pageLimit: Int): String =
        if (count >= pageLimit) "$pageLimit+" else count.toString()

    /** [attention] counts the steps waiting on the user, [checking] whether a step is still being determined. */
    fun usability(attention: Int, checking: Boolean): HomeUsability = when {
        attention > 0 -> HomeUsability.NeedsAttention
        checking -> HomeUsability.Checking
        else -> HomeUsability.Usable
    }

    /** Component mismatch is only an observed `incompatible` protocol or store-schema fact. */
    fun updateSlot(compatibility: Map<String, String>, newerVersionAvailable: Boolean = false): HomeUpdateSlot = HomeUpdateSlot(
        newerVersionAvailable = newerVersionAvailable,
        componentMismatch = compatibility["protocol"] == INCOMPATIBLE ||
            compatibility["store_schema"] == INCOMPATIBLE,
    )

    private const val INCOMPATIBLE = "incompatible"
}
