package dev.hird.android.ui

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.PowerManager
import android.provider.Settings
import android.widget.Toast
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.Dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private const val TAILSCALE = "com.tailscale.ipn"
private const val DISMISSED = "batteryAdviceDismissed"

internal enum class BatteryStatus(val label: String) {
    Exempt("Exempt from Android optimization"),
    Optimized("Check battery settings"),
    Missing("Not installed"),
    Unknown("Status unavailable"),
}

internal data class BatteryAppStatus(val name: String, val packageName: String, val status: BatteryStatus)

internal fun showBatteryGuidance(apps: List<BatteryAppStatus>, permanent: Boolean, dismissed: Boolean): Boolean =
    permanent || (!dismissed && apps.any { it.status == BatteryStatus.Optimized })

internal fun showBatterySettingsAction(status: BatteryStatus, permanent: Boolean): Boolean =
    status != BatteryStatus.Missing && (permanent || status != BatteryStatus.Exempt)

private fun Context.batteryStatus(pkg: String): BatteryStatus = try {
    if (pkg != packageName) packageManager.getApplicationInfo(pkg, 0)
    val power = getSystemService(PowerManager::class.java) ?: return BatteryStatus.Unknown
    if (power.isIgnoringBatteryOptimizations(pkg))
        BatteryStatus.Exempt else BatteryStatus.Optimized
} catch (_: PackageManager.NameNotFoundException) {
    BatteryStatus.Missing
} catch (_: SecurityException) {
    BatteryStatus.Unknown
}

private fun Context.openBatterySettings(pkg: String) {
    val details = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", pkg, null))
    if (runCatching { startActivity(details) }.isFailure &&
        runCatching { startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)) }.isFailure) {
        Toast.makeText(this, "Open Settings → Apps → Battery on this phone.", Toast.LENGTH_LONG).show()
    }
}

/** One hint per phone, independent of the selected hub. OEM restrictions can differ from Doze. */
@Composable
internal fun BatteryGuidance(
    permanent: Boolean = false,
    inset: Dp = if (permanent) LocalMetrics.current.zero else LocalMetrics.current.m,
) {
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    val scope = rememberCoroutineScope()
    val prefs = remember(context) { context.getSharedPreferences("connection", Context.MODE_PRIVATE) }
    var dismissed by remember { mutableStateOf(false) }
    var result by remember { mutableStateOf<List<BatteryAppStatus>?>(null) }
    if (!permanent && dismissed) return
    DisposableEffect(lifecycle, permanent, context) {
        var refresh: Job? = null
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                refresh?.cancel()
                refresh = scope.launch {
                    result = withContext(Dispatchers.IO) {
                        if (!permanent && prefs.getBoolean(DISMISSED, false)) return@withContext emptyList()
                        listOf("HIRD" to context.packageName, "Tailscale" to TAILSCALE)
                            .map { (name, pkg) -> BatteryAppStatus(name, pkg, context.batteryStatus(pkg)) }
                    }
                }
            }
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer); refresh?.cancel() }
    }
    val m = LocalMetrics.current
    // LazyColumn skips a zero-height first item and anchors the next row above the hint.
    if (result == null && !permanent) {
        Spacer(Modifier.height(m.hairline))
        return
    }
    val apps = result.orEmpty()
    if (!showBatteryGuidance(apps, permanent, dismissed)) return
    val c = LocalHird.current
    val type = LocalType.current
    Column(Modifier.fillMaxWidth().padding(vertical = m.s, horizontal = inset)
        .background(c.raised, RoundedCornerShape(m.controlRadius)).padding(m.m)) {
        T("Connection stability", type.heading)
        T("If you lose connection in the background, open each app’s Battery settings and choose Unrestricted. This may use more battery.",
            type.small, c.muted)
        for ((name, pkg, status) in apps) {
            T("$name · ${status.label}", type.ui, modifier = Modifier.padding(top = m.s))
            if (showBatterySettingsAction(status, permanent)) {
                TextAction("Open $name settings", color = c.accent) { context.openBatterySettings(pkg) }
            }
        }
        if (permanent) {
            T("Android reports its own battery optimizations. Your phone may have additional restrictions.", type.small, c.muted)
        } else {
            TextAction("Don’t show again") {
                prefs.edit().putBoolean(DISMISSED, true).apply()
                dismissed = true
            }
        }
    }
}
