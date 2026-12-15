package dev.hird.android.ui

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.systemBarsPadding
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import dev.hird.android.core.HirdRuntime
import dev.hird.android.core.jsonOf

/** Offline Compose fixture for the emulator's Teams settings instrumentation. */
class TeamsSettingsFixtureActivity : ComponentActivity() {
    var mode by mutableStateOf("off")
        private set

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            HirdTheme(null) {
                Column(Modifier.systemBarsPadding()) {
                    val desktop = jsonOf(
                        "selected" to jsonOf("target" to "fixture", "host" to "desktop.invalid", "port" to 3389),
                        "stream" to 42,
                        "teamsMode" to mode,
                        "teamsCallsAvailable" to true,
                        "teamsLocalConsent" to false,
                        "teamsHelp" to "Applies at the next connection.",
                        "teamsStatus" to "No Teams media opening",
                        "teamsTrace" to "synthetic timing data",
                    )
                    TeamsOptions(desktop) { command, payload ->
                        check(command == "desktop.teamsMode")
                        val fields = payload as Map<*, *>
                        check(fields["id"] == desktop["selected"] && fields["stream"] == 42L)
                        mode = fields["mode"] as String
                    }
                }
            }
        }
    }

    override fun onStart() {
        super.onStart()
        HirdRuntime.visible(true)
    }

    override fun onStop() {
        HirdRuntime.visible(false)
        super.onStop()
    }
}
