package dev.yaac.android.ui

/** A visit opened from the compact agent list stops at its entry in controller history. */
internal fun backGoesToAgentList(thread: String?, listEntry: String?, canBack: Boolean): Boolean =
    !canBack || (listEntry != null && thread == listEntry)

/** Return to the agent selection of the thread that opened this parent. */
internal data class AgentParentVisit(
    val source: String,
    val parent: String,
    val atHidden: Boolean,
    val returning: Boolean = false,
) {
    fun canReturnFrom(thread: String?): Boolean = !returning && thread == parent

    fun restoreSelection(thread: String?, agentsOwner: String?): Boolean =
        returning && thread == source && agentsOwner == source
}
