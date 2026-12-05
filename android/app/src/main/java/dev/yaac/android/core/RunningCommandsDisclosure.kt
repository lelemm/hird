package dev.yaac.android.core

import kotlinx.serialization.json.JsonElement

/** Process-local state, independent of the active chat and of the controller projecting it. */
internal class RunningCommandsDisclosure(private val broadcast: (String, Any?) -> Unit) {
    // Written on the UI thread; the development TCP transport reads it at (re)connect.
    @Volatile private var expanded = false

    fun toggle(key: String?, origin: StartupFrame, current: StartupFrame, composer: JsonElement?) {
        if (origin.readOnly || origin != current) return
        if (key == null || key != composer["key"].text || composer["runningCommands"].obj == null) return
        expanded = !expanded
        sync(broadcast)
    }

    fun sync(send: (String, Any?) -> Unit) = send(COMMAND, payload())

    fun initialCommand(): String = controllerCommand(COMMAND, toJson(payload()), staleFrame = false)

    // A logical Quit may close the UI without immediately killing the process.
    fun reset() {
        expanded = false
    }

    private fun payload() = mapOf("expanded" to expanded)

    private companion object {
        const val COMMAND = "shell.runningCommandsExpanded"
    }
}
